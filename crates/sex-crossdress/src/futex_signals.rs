// SPDX-License-Identifier: GPL-3.0-only
//! Linux `futex(2)` wait-queue and POSIX signal state (`sigprocmask`, `sigaction`,
//! `signalfd`) shims for Crossdress (`#![no_std]` + `alloc`), strictly sandboxed
//! inside a SexOS Collar jail.
//!
//! - [`FutexTable`]: `FUTEX_WAIT` atomic value-check, `FUTEX_WAKE(n)`, `FUTEX_REQUEUE` /
//!   `FUTEX_CMP_REQUEUE`, and 32-bit bitset matching, scoped to a single [`CollarJail`]
//!   address range.
//! - [`SignalTable`]: per-thread pending/blocked 64-bit signal masks, unblockable and
//!   uncatchable `SIGKILL` / `SIGSTOP` invariants, `SA_RESTART` / `SA_ONSTACK` delivery
//!   semantics, and [`SignalFd`] consumption, strictly rejecting cross-jail signals.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::vec::Vec;

/// Default Linux futex bitset matching every waiter (`FUTEX_BITSET_MATCH_ANY`).
pub const FUTEX_BITSET_MATCH_ANY: u32 = 0xFFFF_FFFF;

/// Collar jail sandbox boundary governing both futex address space and signal isolation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CollarJail {
    /// Unique Collar jail identifier.
    pub jail_id: u64,
    /// Inclusive lower bound of guest virtual address space for futex words.
    pub addr_base: u64,
    /// Exclusive upper bound of guest virtual address space for futex words.
    pub addr_limit: u64,
}

impl CollarJail {
    /// Creates a new Collar jail descriptor with `[addr_base, addr_limit)`.
    pub const fn new(jail_id: u64, addr_base: u64, addr_limit: u64) -> Self {
        Self {
            jail_id,
            addr_base,
            addr_limit,
        }
    }

    /// Returns `true` if `uaddr` is 4-byte aligned and falls strictly within `[addr_base, addr_limit)`.
    #[inline]
    pub const fn contains_futex_word(&self, uaddr: u64) -> bool {
        if (uaddr & 0x3) != 0 {
            return false;
        }
        match uaddr.checked_add(4) {
            Some(end) => uaddr >= self.addr_base && end <= self.addr_limit,
            None => false,
        }
    }
}

// ============================================================================
// Linux futex(2) wait-queue
// ============================================================================

/// Error returned by [`FutexTable`] operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FutexError {
    /// Atomic value check failed (`*uaddr != expected`), equivalent to `EAGAIN`.
    WouldBlock,
    /// Invalid argument: unaligned `uaddr` or zero `bitset` (`EINVAL`).
    InvalidArg,
    /// `uaddr` lies outside the Collar jail's permitted address range (`EFAULT`).
    OutOfBounds,
    /// Caller attempted to operate across a Collar jail boundary (`EPERM`).
    CrossJailDenied,
}

/// One blocked thread waiting in a futex queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FutexWaiter {
    pub tid: u64,
    pub bitset: u32,
}

/// Result of a [`FutexTable::requeue`] operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequeueResult {
    /// Thread IDs woken directly from `src_uaddr`.
    pub woken: Vec<u64>,
    /// Number of remaining waiters moved from `src_uaddr` to `dst_uaddr`.
    pub requeued: usize,
}

/// Collar-jailed Linux `futex(2)` wait-queue table.
#[derive(Debug)]
pub struct FutexTable {
    jail: CollarJail,
    queues: BTreeMap<u64, VecDeque<FutexWaiter>>,
}

impl FutexTable {
    /// Creates a futex table bound strictly to `jail`.
    pub fn new(jail: CollarJail) -> Self {
        Self {
            jail,
            queues: BTreeMap::new(),
        }
    }

    /// Returns the Collar jail owning this futex table.
    pub const fn jail(&self) -> CollarJail {
        self.jail
    }

    fn validate_access(&self, caller_jail_id: u64, uaddr: u64) -> Result<(), FutexError> {
        if caller_jail_id != self.jail.jail_id {
            return Err(FutexError::CrossJailDenied);
        }
        if (uaddr & 0x3) != 0 {
            return Err(FutexError::InvalidArg);
        }
        if !self.jail.contains_futex_word(uaddr) {
            return Err(FutexError::OutOfBounds);
        }
        Ok(())
    }

    /// `FUTEX_WAIT` / `FUTEX_WAIT_BITSET`: atomically checks `current_val == expected_val`
    /// and enqueues `tid` with `bitset` on `uaddr` if they match.
    pub fn wait(
        &mut self,
        caller_jail_id: u64,
        tid: u64,
        uaddr: u64,
        current_val: u32,
        expected_val: u32,
        bitset: u32,
    ) -> Result<(), FutexError> {
        self.validate_access(caller_jail_id, uaddr)?;
        if bitset == 0 {
            return Err(FutexError::InvalidArg);
        }
        if current_val != expected_val {
            return Err(FutexError::WouldBlock);
        }
        self.queues
            .entry(uaddr)
            .or_default()
            .push_back(FutexWaiter { tid, bitset });
        Ok(())
    }

    /// `FUTEX_WAKE` / `FUTEX_WAKE_BITSET`: wakes up to `max_wake` waiters on `uaddr` whose
    /// `bitset` intersects `wake_bitset`, in FIFO order.
    pub fn wake(
        &mut self,
        caller_jail_id: u64,
        uaddr: u64,
        max_wake: usize,
        wake_bitset: u32,
    ) -> Result<Vec<u64>, FutexError> {
        self.validate_access(caller_jail_id, uaddr)?;
        if wake_bitset == 0 {
            return Err(FutexError::InvalidArg);
        }
        let mut woken = Vec::new();
        if max_wake == 0 {
            return Ok(woken);
        }
        let Some(queue) = self.queues.get_mut(&uaddr) else {
            return Ok(woken);
        };

        let mut remaining = VecDeque::with_capacity(queue.len());
        while let Some(w) = queue.pop_front() {
            if woken.len() < max_wake && (w.bitset & wake_bitset) != 0 {
                woken.push(w.tid);
            } else {
                remaining.push_back(w);
            }
        }
        if remaining.is_empty() {
            self.queues.remove(&uaddr);
        } else {
            *queue = remaining;
        }
        Ok(woken)
    }

    /// `FUTEX_REQUEUE` / `FUTEX_CMP_REQUEUE`: optionally checks `current == expected`,
    /// wakes up to `max_wake` waiters from `src_uaddr`, and moves up to `max_requeue`
    /// remaining waiters from `src_uaddr` to `dst_uaddr`.
    pub fn requeue(
        &mut self,
        caller_jail_id: u64,
        src_uaddr: u64,
        dst_uaddr: u64,
        max_wake: usize,
        max_requeue: usize,
        cmp_val: Option<(u32, u32)>,
    ) -> Result<RequeueResult, FutexError> {
        self.validate_access(caller_jail_id, src_uaddr)?;
        self.validate_access(caller_jail_id, dst_uaddr)?;
        if let Some((cur, expected)) = cmp_val {
            if cur != expected {
                return Err(FutexError::WouldBlock);
            }
        }

        let mut woken = Vec::new();
        let mut moved = Vec::new();

        if let Some(src_q) = self.queues.get_mut(&src_uaddr) {
            while woken.len() < max_wake {
                if let Some(w) = src_q.pop_front() {
                    woken.push(w.tid);
                } else {
                    break;
                }
            }
            if src_uaddr != dst_uaddr {
                while moved.len() < max_requeue {
                    if let Some(w) = src_q.pop_front() {
                        moved.push(w);
                    } else {
                        break;
                    }
                }
            }
            if src_q.is_empty() {
                self.queues.remove(&src_uaddr);
            }
        }

        let requeued = moved.len();
        if requeued > 0 {
            self.queues.entry(dst_uaddr).or_default().extend(moved);
        }

        Ok(RequeueResult { woken, requeued })
    }

    /// Returns the number of threads currently queued on `uaddr`.
    pub fn waiter_count(&self, uaddr: u64) -> usize {
        self.queues.get(&uaddr).map_or(0, VecDeque::len)
    }

    /// Removes a specific `tid` from `uaddr` (e.g. on timeout or signal interruption).
    pub fn remove_waiter(&mut self, caller_jail_id: u64, uaddr: u64, tid: u64) -> Result<bool, FutexError> {
        self.validate_access(caller_jail_id, uaddr)?;
        let Some(queue) = self.queues.get_mut(&uaddr) else {
            return Ok(false);
        };
        let mut removed = false;
        let mut kept = VecDeque::with_capacity(queue.len());
        while let Some(w) = queue.pop_front() {
            if !removed && w.tid == tid {
                removed = true;
            } else {
                kept.push_back(w);
            }
        }
        if kept.is_empty() {
            self.queues.remove(&uaddr);
        } else {
            *queue = kept;
        }
        Ok(removed)
    }
}

// ============================================================================
// POSIX signal state & signalfd(2), Collar-jailed
// ============================================================================

pub const SIGHUP: u8 = 1;
pub const SIGINT: u8 = 2;
pub const SIGQUIT: u8 = 3;
pub const SIGILL: u8 = 4;
pub const SIGTRAP: u8 = 5;
pub const SIGABRT: u8 = 6;
pub const SIGBUS: u8 = 7;
pub const SIGFPE: u8 = 8;
pub const SIGKILL: u8 = 9;
pub const SIGUSR1: u8 = 10;
pub const SIGSEGV: u8 = 11;
pub const SIGUSR2: u8 = 12;
pub const SIGPIPE: u8 = 13;
pub const SIGALRM: u8 = 14;
pub const SIGTERM: u8 = 15;
pub const SIGCHLD: u8 = 17;
pub const SIGCONT: u8 = 18;
pub const SIGSTOP: u8 = 19;
pub const SIGTSTP: u8 = 20;
pub const SIGRTMIN: u8 = 34;
pub const SIGRTMAX: u8 = 64;

/// `SA_SIGINFO`: pass extended `siginfo_t` to handler.
pub const SA_SIGINFO: u32 = 0x0000_0004;
/// `SA_ONSTACK`: execute signal handler on the thread's alternate signal stack.
pub const SA_ONSTACK: u32 = 0x0800_0000;
/// `SA_RESTART`: automatically restart interrupted slow syscalls.
pub const SA_RESTART: u32 = 0x1000_0000;
/// `SA_NODEFER`: do not block the signal itself while its handler runs.
pub const SA_NODEFER: u32 = 0x4000_0000;
/// `SA_RESETHAND`: reset disposition to `SigHandler::Default` upon entry.
pub const SA_RESETHAND: u32 = 0x8000_0000;

/// 64-bit POSIX signal bitmask (`sigset_t`, signals `1..=64` mapped to bits `0..=63`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SignalSet(pub u64);

impl SignalSet {
    /// Empty signal set.
    pub const EMPTY: Self = Self(0);
    /// Full 64-signal mask.
    pub const ALL: Self = Self(u64::MAX);
    /// Mask containing `SIGKILL` and `SIGSTOP`, which POSIX forbids blocking, catching, or ignoring.
    pub const UNBLOCKABLE: Self =
        Self((1u64 << (SIGKILL - 1)) | (1u64 << (SIGSTOP - 1)));

    /// Returns the bit for `signum` (`1..=64`), or `None` if out of range.
    #[inline]
    pub const fn bit(signum: u8) -> Option<u64> {
        if signum >= 1 && signum <= 64 {
            Some(1u64 << (signum - 1))
        } else {
            None
        }
    }

    /// Creates a `SignalSet` containing a single signal (or empty if invalid).
    #[inline]
    pub const fn single(signum: u8) -> Self {
        match Self::bit(signum) {
            Some(b) => Self(b),
            None => Self::EMPTY,
        }
    }

    /// Adds `signum` to the set.
    #[inline]
    pub fn add(&mut self, signum: u8) -> bool {
        if let Some(b) = Self::bit(signum) {
            self.0 |= b;
            true
        } else {
            false
        }
    }

    /// Removes `signum` from the set.
    #[inline]
    pub fn remove(&mut self, signum: u8) -> bool {
        if let Some(b) = Self::bit(signum) {
            self.0 &= !b;
            true
        } else {
            false
        }
    }

    /// Returns `true` if `signum` is present in the set.
    #[inline]
    pub const fn contains(self, signum: u8) -> bool {
        match Self::bit(signum) {
            Some(b) => (self.0 & b) != 0,
            None => false,
        }
    }

    /// Returns `true` if no signals are set.
    #[inline]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Strips `SIGKILL` and `SIGSTOP` from the set.
    #[inline]
    pub const fn without_unblockable(self) -> Self {
        Self(self.0 & !Self::UNBLOCKABLE.0)
    }

    /// Returns the lowest-numbered signal (`1..=64`) set in `self`, if any.
    #[inline]
    pub const fn lowest_signal(self) -> Option<u8> {
        if self.0 == 0 {
            None
        } else {
            Some(self.0.trailing_zeros() as u8 + 1)
        }
    }
}

/// Signal disposition (`sa_handler`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SigHandler {
    #[default]
    Default,
    Ignore,
    /// Guest userland handler entry RIP.
    User(u64),
}

/// POSIX `sigaction` entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SigAction {
    pub handler: SigHandler,
    pub mask: SignalSet,
    pub flags: u32,
}

/// Operation for `sigprocmask(2)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SigHow {
    /// `SIG_BLOCK`: add signals to the blocked mask.
    Block,
    /// `SIG_UNBLOCK`: remove signals from the blocked mask.
    Unblock,
    /// `SIG_SETMASK`: replace the blocked mask.
    SetMask,
}

/// Alternate signal stack (`sigaltstack(2)`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SigAltStack {
    pub sp: u64,
    pub size: u64,
}

/// Error returned by [`SignalTable`] operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignalError {
    /// Signal number outside `1..=64` (`EINVAL`).
    InvalidSignal,
    /// Attempted to catch or ignore `SIGKILL` or `SIGSTOP` (`EINVAL`).
    UnblockableSignal,
    /// Target thread is not registered in this jail (`ESRCH`).
    NoSuchThread,
    /// Cross-jail signal delivery attempted (`EPERM`).
    CrossJailDenied,
    /// `signalfd` read has no matching pending signal (`EAGAIN`).
    WouldBlock,
}

/// Metadata produced when a signal is dequeued for delivery to a guest thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeliveredSignal {
    pub signum: u8,
    pub sender_tid: u64,
    pub handler: SigHandler,
    /// `true` if `SA_RESTART` was set on the installed `SigAction`.
    pub restart_syscall: bool,
    /// `true` if `SA_ONSTACK` was set and an alternate signal stack is configured.
    pub use_altstack: bool,
    /// Alternate signal stack to switch to when `use_altstack` is `true`.
    pub altstack: Option<SigAltStack>,
    /// Previous blocked mask to restore on `rt_sigreturn`.
    pub saved_mask: SignalSet,
}

/// Virtual `signalfd(2)` descriptor watching a subset of pending signals.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SignalFd {
    mask: SignalSet,
}

impl SignalFd {
    /// Creates a `signalfd` watching `mask` (automatically strips `SIGKILL`/`SIGSTOP`
    /// per Linux `signalfd(2)` semantics).
    pub const fn new(mask: SignalSet) -> Self {
        Self {
            mask: mask.without_unblockable(),
        }
    }

    /// Updates the watched signal mask (still stripping `SIGKILL`/`SIGSTOP`).
    pub fn set_mask(&mut self, mask: SignalSet) {
        self.mask = mask.without_unblockable();
    }

    /// Returns the effective watched mask.
    pub const fn mask(&self) -> SignalSet {
        self.mask
    }
}

/// Record returned by reading a [`SignalFd`] (`struct signalfd_siginfo` subset).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SignalfdSiginfo {
    pub signum: u8,
    pub sender_tid: u64,
    pub jail_id: u64,
}

#[derive(Debug, Default)]
struct ThreadSignalState {
    pending: SignalSet,
    blocked: SignalSet,
    actions: BTreeMap<u8, SigAction>,
    altstack: Option<SigAltStack>,
    pending_senders: BTreeMap<u8, u64>,
}

/// Collar-jailed POSIX signal state table managing threads within one [`CollarJail`].
#[derive(Debug)]
pub struct SignalTable {
    jail: CollarJail,
    threads: BTreeMap<u64, ThreadSignalState>,
}

impl SignalTable {
    /// Creates a signal table scoped strictly to `jail`.
    pub fn new(jail: CollarJail) -> Self {
        Self {
            jail,
            threads: BTreeMap::new(),
        }
    }

    /// Returns the owning Collar jail.
    pub const fn jail(&self) -> CollarJail {
        self.jail
    }

    /// Registers a thread `tid` inside this Collar jail.
    pub fn register_thread(&mut self, tid: u64) {
        self.threads.entry(tid).or_default();
    }

    /// Removes a thread `tid` from this Collar jail.
    pub fn unregister_thread(&mut self, tid: u64) -> bool {
        self.threads.remove(&tid).is_some()
    }

    /// Installs or clears the alternate signal stack (`sigaltstack(2)`).
    pub fn set_altstack(
        &mut self,
        tid: u64,
        altstack: Option<SigAltStack>,
    ) -> Result<(), SignalError> {
        let st = self.threads.get_mut(&tid).ok_or(SignalError::NoSuchThread)?;
        st.altstack = altstack;
        Ok(())
    }

    /// Modifies a thread's blocked signal mask (`sigprocmask(2)`), returning the previous mask.
    ///
    /// Enforces the POSIX invariant that `SIGKILL` and `SIGSTOP` can NEVER be blocked.
    pub fn sigprocmask(
        &mut self,
        tid: u64,
        how: SigHow,
        set: SignalSet,
    ) -> Result<SignalSet, SignalError> {
        let st = self.threads.get_mut(&tid).ok_or(SignalError::NoSuchThread)?;
        let prev = st.blocked;
        let next = match how {
            SigHow::Block => SignalSet(prev.0 | set.0),
            SigHow::Unblock => SignalSet(prev.0 & !set.0),
            SigHow::SetMask => set,
        };
        st.blocked = next.without_unblockable();
        Ok(prev)
    }

    /// Installs a `sigaction(2)` disposition for `signum`, returning the previous action.
    ///
    /// Enforces the POSIX invariant that `SIGKILL` and `SIGSTOP` cannot be caught or ignored.
    pub fn sigaction(
        &mut self,
        tid: u64,
        signum: u8,
        mut action: SigAction,
    ) -> Result<SigAction, SignalError> {
        if SignalSet::bit(signum).is_none() {
            return Err(SignalError::InvalidSignal);
        }
        if signum == SIGKILL || signum == SIGSTOP {
            return Err(SignalError::UnblockableSignal);
        }
        action.mask = action.mask.without_unblockable();
        let st = self.threads.get_mut(&tid).ok_or(SignalError::NoSuchThread)?;
        let prev = st.actions.insert(signum, action).unwrap_or_default();
        Ok(prev)
    }

    /// Sends `signum` to `target_tid`. Rejects any sender from a different Collar jail.
    pub fn send_signal(
        &mut self,
        sender_jail_id: u64,
        sender_tid: u64,
        target_tid: u64,
        signum: u8,
    ) -> Result<(), SignalError> {
        if sender_jail_id != self.jail.jail_id {
            return Err(SignalError::CrossJailDenied);
        }
        if SignalSet::bit(signum).is_none() {
            return Err(SignalError::InvalidSignal);
        }
        let st = self
            .threads
            .get_mut(&target_tid)
            .ok_or(SignalError::NoSuchThread)?;
        st.pending.add(signum);
        st.pending_senders.insert(signum, sender_tid);
        Ok(())
    }

    /// Returns `(pending, blocked)` bitmasks for `tid`.
    pub fn masks(&self, tid: u64) -> Result<(SignalSet, SignalSet), SignalError> {
        let st = self.threads.get(&tid).ok_or(SignalError::NoSuchThread)?;
        Ok((st.pending, st.blocked))
    }

    /// Dequeues and prepares the next deliverable signal for `tid`.
    ///
    /// `SIGKILL` and `SIGSTOP` are always delivered immediately with `SigHandler::Default`
    /// and can never be masked.
    pub fn deliver_next(&mut self, tid: u64) -> Result<Option<DeliveredSignal>, SignalError> {
        let st = self.threads.get_mut(&tid).ok_or(SignalError::NoSuchThread)?;
        // Defense in depth: ensure blocked never contains SIGKILL/SIGSTOP.
        st.blocked = st.blocked.without_unblockable();

        // Prioritize SIGKILL, then SIGSTOP, then lowest unblocked pending signal.
        let signum = if st.pending.contains(SIGKILL) {
            SIGKILL
        } else if st.pending.contains(SIGSTOP) {
            SIGSTOP
        } else {
            let deliverable = SignalSet(st.pending.0 & !st.blocked.0);
            match deliverable.lowest_signal() {
                Some(s) => s,
                None => return Ok(None),
            }
        };

        st.pending.remove(signum);
        let sender_tid = st.pending_senders.remove(&signum).unwrap_or(0);
        let saved_mask = st.blocked;

        if signum == SIGKILL || signum == SIGSTOP {
            return Ok(Some(DeliveredSignal {
                signum,
                sender_tid,
                handler: SigHandler::Default,
                restart_syscall: false,
                use_altstack: false,
                altstack: None,
                saved_mask,
            }));
        }

        let action = st.actions.get(&signum).copied().unwrap_or_default();
        if (action.flags & SA_RESETHAND) != 0 {
            st.actions.insert(signum, SigAction::default());
        }

        let mut new_mask = SignalSet(st.blocked.0 | action.mask.0);
        if (action.flags & SA_NODEFER) == 0 {
            new_mask.add(signum);
        }
        st.blocked = new_mask.without_unblockable();

        let use_altstack = (action.flags & SA_ONSTACK) != 0 && st.altstack.is_some();
        let altstack = if use_altstack { st.altstack } else { None };

        Ok(Some(DeliveredSignal {
            signum,
            sender_tid,
            handler: action.handler,
            restart_syscall: (action.flags & SA_RESTART) != 0,
            use_altstack,
            altstack,
            saved_mask,
        }))
    }

    /// Restores a thread's signal mask upon `rt_sigreturn`, preserving the unblockable invariant.
    pub fn sigreturn(&mut self, tid: u64, saved_mask: SignalSet) -> Result<(), SignalError> {
        let st = self.threads.get_mut(&tid).ok_or(SignalError::NoSuchThread)?;
        st.blocked = saved_mask.without_unblockable();
        Ok(())
    }

    /// Reads one pending signal matching `sfd.mask()` for `tid` (`signalfd(2)`).
    ///
    /// Note: signals consumed via `signalfd` are typically blocked by the thread so they
    /// are not asynchronously delivered; `SIGKILL` and `SIGSTOP` can never be read via `signalfd`.
    pub fn read_signalfd(
        &mut self,
        tid: u64,
        sfd: &SignalFd,
    ) -> Result<SignalfdSiginfo, SignalError> {
        let st = self.threads.get_mut(&tid).ok_or(SignalError::NoSuchThread)?;
        let effective_mask = sfd.mask().without_unblockable();
        let matching = SignalSet(st.pending.0 & effective_mask.0);
        let Some(signum) = matching.lowest_signal() else {
            return Err(SignalError::WouldBlock);
        };
        st.pending.remove(signum);
        let sender_tid = st.pending_senders.remove(&signum).unwrap_or(0);
        Ok(SignalfdSiginfo {
            signum,
            sender_tid,
            jail_id: self.jail.jail_id,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    const JAIL_A: CollarJail = CollarJail::new(42, 0x1000_0000, 0x2000_0000);
    const JAIL_B_ID: u64 = 99;

    #[test]
    fn futex_wait_atomic_check_and_wake_fifo_and_bitset() {
        let mut ft = FutexTable::new(JAIL_A);
        let addr = 0x1000_1000;

        // Atomic mismatch -> WouldBlock without enqueuing.
        assert_eq!(
            ft.wait(JAIL_A.jail_id, 1, addr, 1, 0, FUTEX_BITSET_MATCH_ANY),
            Err(FutexError::WouldBlock)
        );
        assert_eq!(ft.waiter_count(addr), 0);

        // Enqueue 3 waiters with distinct bitsets.
        ft.wait(JAIL_A.jail_id, 10, addr, 0, 0, 0b0001).unwrap();
        ft.wait(JAIL_A.jail_id, 20, addr, 0, 0, 0b0010).unwrap();
        ft.wait(JAIL_A.jail_id, 30, addr, 0, 0, 0b0011).unwrap();
        assert_eq!(ft.waiter_count(addr), 3);

        // Wake 1 matching bit 0b0010 -> wakes tid 20 only (skips tid 10).
        let w1 = ft.wake(JAIL_A.jail_id, addr, 1, 0b0010).unwrap();
        assert_eq!(w1, vec![20]);
        assert_eq!(ft.waiter_count(addr), 2);

        // Wake all matching ANY -> wakes 10 then 30 in FIFO order.
        let w2 = ft
            .wake(JAIL_A.jail_id, addr, 8, FUTEX_BITSET_MATCH_ANY)
            .unwrap();
        assert_eq!(w2, vec![10, 30]);
        assert_eq!(ft.waiter_count(addr), 0);
    }

    #[test]
    fn futex_requeue_and_cmp_requeue() {
        let mut ft = FutexTable::new(JAIL_A);
        let src = 0x1000_2000;
        let dst = 0x1000_2004;

        for tid in [1, 2, 3, 4] {
            ft.wait(JAIL_A.jail_id, tid, src, 5, 5, FUTEX_BITSET_MATCH_ANY)
                .unwrap();
        }

        // FUTEX_CMP_REQUEUE fails on value mismatch without modifying queues.
        assert_eq!(
            ft.requeue(JAIL_A.jail_id, src, dst, 1, 2, Some((6, 5))),
            Err(FutexError::WouldBlock)
        );
        assert_eq!(ft.waiter_count(src), 4);

        // Wake 1 (tid 1), requeue 2 (tids 2, 3) to dst, leaving tid 4 on src.
        let res = ft
            .requeue(JAIL_A.jail_id, src, dst, 1, 2, Some((5, 5)))
            .unwrap();
        assert_eq!(res.woken, vec![1]);
        assert_eq!(res.requeued, 2);
        assert_eq!(ft.waiter_count(src), 1);
        assert_eq!(ft.waiter_count(dst), 2);

        assert_eq!(
            ft.wake(JAIL_A.jail_id, dst, 4, FUTEX_BITSET_MATCH_ANY)
                .unwrap(),
            vec![2, 3]
        );
        assert_eq!(
            ft.wake(JAIL_A.jail_id, src, 4, FUTEX_BITSET_MATCH_ANY)
                .unwrap(),
            vec![4]
        );
    }

    #[test]
    fn futex_enforces_collar_jail_and_alignment_bounds() {
        let mut ft = FutexTable::new(JAIL_A);
        // Cross-jail denied.
        assert_eq!(
            ft.wait(JAIL_B_ID, 1, 0x1000_0000, 0, 0, FUTEX_BITSET_MATCH_ANY),
            Err(FutexError::CrossJailDenied)
        );
        // Unaligned address rejected.
        assert_eq!(
            ft.wait(JAIL_A.jail_id, 1, 0x1000_0002, 0, 0, FUTEX_BITSET_MATCH_ANY),
            Err(FutexError::InvalidArg)
        );
        // Out of jail bounds rejected.
        assert_eq!(
            ft.wait(JAIL_A.jail_id, 1, 0x2000_0000, 0, 0, FUTEX_BITSET_MATCH_ANY),
            Err(FutexError::OutOfBounds)
        );
        // Zero bitset rejected.
        assert_eq!(
            ft.wait(JAIL_A.jail_id, 1, 0x1000_0000, 0, 0, 0),
            Err(FutexError::InvalidArg)
        );
    }

    #[test]
    fn signals_sigkill_and_sigstop_are_strictly_unblockable_and_uncatchable() {
        let mut st = SignalTable::new(JAIL_A);
        st.register_thread(100);

        // Attempt to block ALL signals -> SIGKILL and SIGSTOP must be stripped.
        st.sigprocmask(100, SigHow::SetMask, SignalSet::ALL).unwrap();
        let (_, blocked) = st.masks(100).unwrap();
        assert!(!blocked.contains(SIGKILL));
        assert!(!blocked.contains(SIGSTOP));
        assert!(blocked.contains(SIGTERM));
        assert!(blocked.contains(SIGUSR1));

        // Attempt to catch or ignore SIGKILL / SIGSTOP -> UnblockableSignal error.
        let ignore = SigAction {
            handler: SigHandler::Ignore,
            mask: SignalSet::EMPTY,
            flags: 0,
        };
        assert_eq!(
            st.sigaction(100, SIGKILL, ignore),
            Err(SignalError::UnblockableSignal)
        );
        assert_eq!(
            st.sigaction(100, SIGSTOP, ignore),
            Err(SignalError::UnblockableSignal)
        );

        // Sending SIGTERM (blocked) + SIGSTOP + SIGKILL: SIGKILL and SIGSTOP still deliver!
        st.send_signal(JAIL_A.jail_id, 1, 100, SIGTERM).unwrap();
        st.send_signal(JAIL_A.jail_id, 2, 100, SIGSTOP).unwrap();
        st.send_signal(JAIL_A.jail_id, 3, 100, SIGKILL).unwrap();

        let d1 = st.deliver_next(100).unwrap().unwrap();
        assert_eq!(d1.signum, SIGKILL);
        assert_eq!(d1.handler, SigHandler::Default);

        let d2 = st.deliver_next(100).unwrap().unwrap();
        assert_eq!(d2.signum, SIGSTOP);
        assert_eq!(d2.handler, SigHandler::Default);

        // SIGTERM remains blocked until unblocked.
        assert!(st.deliver_next(100).unwrap().is_none());
    }

    #[test]
    fn signals_sa_restart_sa_onstack_and_sigreturn() {
        let mut st = SignalTable::new(JAIL_A);
        st.register_thread(7);
        st.set_altstack(
            7,
            Some(SigAltStack {
                sp: 0x1FFF_0000,
                size: 16384,
            }),
        )
        .unwrap();

        st.sigaction(
            7,
            SIGUSR1,
            SigAction {
                handler: SigHandler::User(0x1000_ABCD),
                mask: SignalSet::single(SIGUSR2),
                flags: SA_RESTART | SA_ONSTACK,
            },
        )
        .unwrap();

        st.send_signal(JAIL_A.jail_id, 1, 7, SIGUSR1).unwrap();
        let delivered = st.deliver_next(7).unwrap().unwrap();
        assert_eq!(delivered.signum, SIGUSR1);
        assert_eq!(delivered.handler, SigHandler::User(0x1000_ABCD));
        assert!(delivered.restart_syscall);
        assert!(delivered.use_altstack);
        assert_eq!(
            delivered.altstack,
            Some(SigAltStack {
                sp: 0x1FFF_0000,
                size: 16384,
            })
        );

        // During handler execution, SIGUSR1 and action.mask (SIGUSR2) are blocked.
        let (_, blocked_during) = st.masks(7).unwrap();
        assert!(blocked_during.contains(SIGUSR1));
        assert!(blocked_during.contains(SIGUSR2));

        // rt_sigreturn restores previous mask.
        st.sigreturn(7, delivered.saved_mask).unwrap();
        let (_, blocked_after) = st.masks(7).unwrap();
        assert!(blocked_after.is_empty());
    }

    #[test]
    fn signals_signalfd_delivery_and_cross_jail_isolation() {
        let mut st = SignalTable::new(JAIL_A);
        st.register_thread(50);

        // Cross-jail signal strictly denied.
        assert_eq!(
            st.send_signal(JAIL_B_ID, 1, 50, SIGINT),
            Err(SignalError::CrossJailDenied)
        );

        // Block SIGINT and read it synchronously via signalfd.
        st.sigprocmask(50, SigHow::Block, SignalSet::single(SIGINT))
            .unwrap();
        let sfd = SignalFd::new(SignalSet(
            SignalSet::single(SIGINT).0 | SignalSet::single(SIGKILL).0,
        ));
        // signalfd strips SIGKILL from its mask.
        assert!(!sfd.mask().contains(SIGKILL));
        assert!(sfd.mask().contains(SIGINT));

        assert_eq!(st.read_signalfd(50, &sfd), Err(SignalError::WouldBlock));
        st.send_signal(JAIL_A.jail_id, 9, 50, SIGINT).unwrap();
        st.send_signal(JAIL_A.jail_id, 9, 50, SIGKILL).unwrap();

        // signalfd consumes SIGINT, never SIGKILL.
        let info = st.read_signalfd(50, &sfd).unwrap();
        assert_eq!(
            info,
            SignalfdSiginfo {
                signum: SIGINT,
                sender_tid: 9,
                jail_id: JAIL_A.jail_id,
            }
        );
        assert_eq!(st.read_signalfd(50, &sfd), Err(SignalError::WouldBlock));

        // SIGKILL is still pending for forced delivery.
        let kill = st.deliver_next(50).unwrap().unwrap();
        assert_eq!(kill.signum, SIGKILL);
    }
}
