// SPDX-License-Identifier: GPL-3.0-only
//! Linux `epoll(7)`, `eventfd(2)`, `timerfd(2)`, `socketpair(2)`, and `io_uring(7)`
//! userland compatibility shims for Crossdress (`#![no_std]` + `alloc`).
//!
//! - [`EpollTable`]: level-triggered (default), edge-triggered (`EpollFlags::Et`), and
//!   one-shot (`EpollFlags::Oneshot`) readiness tracking with automatic disarm-after-delivery.
//! - [`EventFd`], [`TimerFd`], [`SocketPair`]: virtual file-descriptor wrappers that plug
//!   directly into [`EpollTable`].
//! - [`IoUringShim`]: translates Linux `io_uring` SQE batches into SexOS zero-copy IPC v2
//!   descriptors ([`IpcV2Descriptor`]) and posts ordered CQEs ([`Cqe`]) with strict
//!   `IOSQE_IO_LINK` linked-chain abort (`-ECANCELED`) on error.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::vec::Vec;
use core::ops::{BitAnd, BitAndAssign, BitOr, BitOrAssign, Not};

/// Linux `-EBADF`.
pub const EBADF: i32 = 9;
/// Linux `-EAGAIN` / `-EWOULDBLOCK`.
pub const EAGAIN: i32 = 11;
/// Linux `-EINVAL`.
pub const EINVAL: i32 = 22;
/// Linux `-EPIPE`.
pub const EPIPE: i32 = 32;
/// Linux `-ETIME`.
pub const ETIME: i32 = 62;
/// Linux `-ECANCELED` (posted for aborted `IOSQE_IO_LINK` chain entries).
pub const ECANCELED: i32 = 125;

/// Error type for `epoll`, virtual fd wrappers, and `io_uring` operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EpollError {
    /// File descriptor is negative or invalid (`EBADF`).
    InvalidFd,
    /// Descriptor is already registered in this epoll instance (`EEXIST`).
    AlreadyExists,
    /// Descriptor is not registered in this epoll instance (`ENOENT`).
    NotFound,
    /// Invalid argument or flags (`EINVAL`).
    InvalidArg,
    /// Non-blocking operation would block (`EAGAIN`).
    WouldBlock,
    /// Peer end of a `socketpair` is closed (`EPIPE`).
    BrokenPipe,
    /// Submission or completion ring is full (`EBUSY`).
    RingFull,
}

/// Linux `epoll` event & trigger flags bitmask.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EpollFlags(pub u32);

#[allow(non_upper_case_globals)]
impl EpollFlags {
    /// No flags set.
    pub const Empty: Self = Self(0);
    /// `EPOLLIN`: ready for reading.
    pub const In: Self = Self(0x0000_0001);
    /// `EPOLLOUT`: ready for writing.
    pub const Out: Self = Self(0x0000_0004);
    /// `EPOLLERR`: error condition (always reported even if unrequested).
    pub const Err: Self = Self(0x0000_0008);
    /// `EPOLLHUP`: hang up (always reported even if unrequested).
    pub const Hup: Self = Self(0x0000_0010);
    /// `EPOLLONESHOT`: disarm watch automatically after a single delivery.
    pub const Oneshot: Self = Self(1 << 30);
    /// `EPOLLET`: edge-triggered readiness delivery.
    pub const Et: Self = Self(1 << 31);

    /// Readiness event mask (excludes behavioral modifier bits `Et` and `Oneshot`).
    const EVENT_MASK: u32 = Self::In.0 | Self::Out.0 | Self::Err.0 | Self::Hup.0;
    /// Condition bits that Linux `epoll_wait` always reports regardless of interest.
    const ALWAYS_REPORT: u32 = Self::Err.0 | Self::Hup.0;

    /// Returns the raw Linux bitmask.
    #[inline]
    pub const fn bits(self) -> u32 {
        self.0
    }

    /// Returns `true` if no bits are set.
    #[inline]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Returns `true` if all bits in `other` are set in `self`.
    #[inline]
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    /// Returns only the readiness event bits (strips `Et` and `Oneshot`).
    #[inline]
    pub const fn event_bits(self) -> Self {
        Self(self.0 & Self::EVENT_MASK)
    }
}

impl BitOr for EpollFlags {
    type Output = Self;
    #[inline]
    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

impl BitOrAssign for EpollFlags {
    #[inline]
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

impl BitAnd for EpollFlags {
    type Output = Self;
    #[inline]
    fn bitand(self, rhs: Self) -> Self {
        Self(self.0 & rhs.0)
    }
}

impl BitAndAssign for EpollFlags {
    #[inline]
    fn bitand_assign(&mut self, rhs: Self) {
        self.0 &= rhs.0;
    }
}

impl Not for EpollFlags {
    type Output = Self;
    #[inline]
    fn not(self) -> Self {
        Self(!self.0)
    }
}

/// `epoll_ctl(2)` operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EpollCtl {
    /// `EPOLL_CTL_ADD`: register a new descriptor.
    Add,
    /// `EPOLL_CTL_MOD`: modify interest flags/data and re-arm `EPOLLONESHOT` / `EPOLLET`.
    Mod,
    /// `EPOLL_CTL_DEL`: remove a registered descriptor.
    Del,
}

/// Event returned by [`EpollTable::wait`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EpollEvent {
    pub fd: i32,
    pub events: EpollFlags,
    pub data: u64,
}

#[derive(Debug, Clone, Copy)]
struct WatchEntry {
    interest: EpollFlags,
    data: u64,
    ready: EpollFlags,
    /// Armed state; cleared after delivery when `EpollFlags::Oneshot` is set.
    armed: bool,
    /// Pending edge latch for `EpollFlags::Et`; set on rising readiness edge or Add/Mod.
    edge_pending: bool,
}

impl WatchEntry {
    #[inline]
    fn effective_events(&self) -> EpollFlags {
        let mask = self.interest.event_bits().0 | EpollFlags::ALWAYS_REPORT;
        EpollFlags(self.ready.event_bits().0 & mask)
    }

    #[inline]
    fn is_deliverable(&self) -> bool {
        if !self.armed {
            return false;
        }
        let eff = self.effective_events();
        if eff.is_empty() {
            return false;
        }
        if self.interest.contains(EpollFlags::Et) {
            self.edge_pending
        } else {
            true
        }
    }
}

/// Linux `epoll` instance emulator.
///
/// Supports level-triggered (default), edge-triggered (`EPOLLET`), and one-shot
/// (`EPOLLONESHOT`) watches with deterministic fd-ordered delivery.
#[derive(Debug, Default)]
pub struct EpollTable {
    watches: BTreeMap<i32, WatchEntry>,
    /// Current readiness state for known fds even before `Add`.
    fd_readiness: BTreeMap<i32, EpollFlags>,
}

impl EpollTable {
    /// Creates an empty `epoll` table.
    pub fn new() -> Self {
        Self {
            watches: BTreeMap::new(),
            fd_readiness: BTreeMap::new(),
        }
    }

    /// Returns the number of registered watches.
    pub fn len(&self) -> usize {
        self.watches.len()
    }

    /// Returns `true` if no descriptors are currently watched.
    pub fn is_empty(&self) -> bool {
        self.watches.is_empty()
    }

    /// Performs `epoll_ctl(ADD | MOD | DEL)`.
    pub fn ctl(
        &mut self,
        op: EpollCtl,
        fd: i32,
        interest: EpollFlags,
        data: u64,
    ) -> Result<(), EpollError> {
        if fd < 0 {
            return Err(EpollError::InvalidFd);
        }
        match op {
            EpollCtl::Add => {
                if self.watches.contains_key(&fd) {
                    return Err(EpollError::AlreadyExists);
                }
                let ready = self
                    .fd_readiness
                    .get(&fd)
                    .copied()
                    .unwrap_or(EpollFlags::Empty);
                let mut entry = WatchEntry {
                    interest,
                    data,
                    ready,
                    armed: true,
                    edge_pending: false,
                };
                if !entry.effective_events().is_empty() {
                    entry.edge_pending = true;
                }
                self.watches.insert(fd, entry);
                Ok(())
            }
            EpollCtl::Mod => {
                let entry = self.watches.get_mut(&fd).ok_or(EpollError::NotFound)?;
                entry.interest = interest;
                entry.data = data;
                // Linux epoll_ctl(MOD) re-arms EPOLLONESHOT and re-evaluates EPOLLET.
                entry.armed = true;
                entry.edge_pending = !entry.effective_events().is_empty();
                Ok(())
            }
            EpollCtl::Del => {
                self.watches.remove(&fd).ok_or(EpollError::NotFound)?;
                Ok(())
            }
        }
    }

    /// Replaces the current readiness bitmask for `fd` and latches any rising edges.
    pub fn update_readiness(&mut self, fd: i32, ready: EpollFlags) {
        let ready = ready.event_bits();
        self.fd_readiness.insert(fd, ready);
        if let Some(entry) = self.watches.get_mut(&fd) {
            let prev = entry.ready.event_bits();
            let rising = EpollFlags(ready.0 & !prev.0);
            entry.ready = ready;
            let mask = entry.interest.event_bits().0 | EpollFlags::ALWAYS_REPORT;
            if (rising.0 & mask) != 0 {
                entry.edge_pending = true;
            }
        }
    }

    /// Sets additional readiness bits on `fd` (bitwise OR).
    pub fn set_ready(&mut self, fd: i32, bits: EpollFlags) {
        let cur = self
            .fd_readiness
            .get(&fd)
            .copied()
            .unwrap_or(EpollFlags::Empty);
        self.update_readiness(fd, cur | bits.event_bits());
    }

    /// Clears readiness bits on `fd` (bitwise AND NOT).
    pub fn clear_ready(&mut self, fd: i32, bits: EpollFlags) {
        let cur = self
            .fd_readiness
            .get(&fd)
            .copied()
            .unwrap_or(EpollFlags::Empty);
        self.update_readiness(fd, cur & !bits.event_bits());
    }

    /// Synchronizes an [`EventFd`]'s readiness into the epoll table.
    pub fn sync_eventfd(&mut self, fd: i32, efd: &EventFd) {
        self.update_readiness(fd, efd.readiness());
    }

    /// Synchronizes a [`TimerFd`]'s readiness into the epoll table.
    pub fn sync_timerfd(&mut self, fd: i32, tfd: &TimerFd) {
        self.update_readiness(fd, tfd.readiness());
    }

    /// Synchronizes both ends of a [`SocketPair`] into the epoll table.
    pub fn sync_socketpair(&mut self, fd_a: i32, fd_b: i32, pair: &SocketPair) {
        self.update_readiness(fd_a, pair.readiness(SocketEnd::A));
        self.update_readiness(fd_b, pair.readiness(SocketEnd::B));
    }

    /// Returns whether `fd` is currently armed (false after `EPOLLONESHOT` delivery).
    pub fn is_armed(&self, fd: i32) -> Option<bool> {
        self.watches.get(&fd).map(|w| w.armed)
    }

    /// Collects up to `max_events` ready events (`epoll_wait(2)`).
    ///
    /// - Level-triggered entries stay deliverable while ready.
    /// - Edge-triggered (`EpollFlags::Et`) entries clear their edge latch on delivery.
    /// - One-shot (`EpollFlags::Oneshot`) entries are automatically disarmed on delivery
    ///   and must be re-armed via `EpollCtl::Mod`.
    pub fn wait(&mut self, max_events: usize) -> Vec<EpollEvent> {
        let mut out = Vec::new();
        if max_events == 0 {
            return out;
        }
        for (&fd, entry) in self.watches.iter_mut() {
            if out.len() >= max_events {
                break;
            }
            if entry.is_deliverable() {
                let events = entry.effective_events();
                out.push(EpollEvent {
                    fd,
                    events,
                    data: entry.data,
                });
                if entry.interest.contains(EpollFlags::Et) {
                    entry.edge_pending = false;
                }
                if entry.interest.contains(EpollFlags::Oneshot) {
                    entry.armed = false;
                    entry.edge_pending = false;
                }
            }
        }
        out
    }
}

/// Linux `eventfd(2)` virtual file descriptor wrapper (counter and semaphore modes).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventFd {
    counter: u64,
    semaphore_mode: bool,
}

impl EventFd {
    /// Maximum allowed counter value (`UINT64_MAX - 1`, per Linux `eventfd(2)`).
    pub const MAX_COUNTER: u64 = u64::MAX - 1;

    /// Creates a new `eventfd` with initial `counter` and optional `EFD_SEMAPHORE` mode.
    pub fn new(initial: u64, semaphore_mode: bool) -> Result<Self, EpollError> {
        if initial == u64::MAX {
            return Err(EpollError::InvalidArg);
        }
        Ok(Self {
            counter: initial,
            semaphore_mode,
        })
    }

    /// Returns the current 64-bit counter value.
    pub fn counter(&self) -> u64 {
        self.counter
    }

    /// Adds `val` to the counter (`write(2)`).
    pub fn write(&mut self, val: u64) -> Result<(), EpollError> {
        if val == u64::MAX {
            return Err(EpollError::InvalidArg);
        }
        match self.counter.checked_add(val) {
            Some(next) if next <= Self::MAX_COUNTER => {
                self.counter = next;
                Ok(())
            }
            _ => Err(EpollError::WouldBlock),
        }
    }

    /// Reads the counter (`read(2)`).
    ///
    /// In semaphore mode, decrements by 1 and returns `1`. Otherwise returns the full
    /// counter and resets it to `0`.
    pub fn read(&mut self) -> Result<u64, EpollError> {
        if self.counter == 0 {
            return Err(EpollError::WouldBlock);
        }
        if self.semaphore_mode {
            self.counter -= 1;
            Ok(1)
        } else {
            let v = self.counter;
            self.counter = 0;
            Ok(v)
        }
    }

    /// Computes current `epoll` readiness for this `eventfd`.
    pub fn readiness(&self) -> EpollFlags {
        let mut flags = EpollFlags::Empty;
        if self.counter > 0 {
            flags |= EpollFlags::In;
        }
        if self.counter < Self::MAX_COUNTER {
            flags |= EpollFlags::Out;
        }
        flags
    }
}

/// Linux `timerfd(2)` monotonic virtual file descriptor wrapper.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TimerFd {
    next_expiry_ns: Option<u64>,
    interval_ns: u64,
    expirations: u64,
}

impl TimerFd {
    /// Creates a disarmed `timerfd`.
    pub fn new() -> Self {
        Self::default()
    }

    /// Arms or disarms the timer (`timerfd_settime(2)`).
    ///
    /// Passing `initial_delay_ns == 0` disarms the timer and clears pending expirations.
    pub fn set_time(&mut self, now_ns: u64, initial_delay_ns: u64, interval_ns: u64) {
        self.expirations = 0;
        if initial_delay_ns == 0 {
            self.next_expiry_ns = None;
            self.interval_ns = 0;
        } else {
            self.next_expiry_ns = Some(now_ns.saturating_add(initial_delay_ns));
            self.interval_ns = interval_ns;
        }
    }

    /// Disarms the timer and clears pending expirations.
    pub fn disarm(&mut self) {
        self.next_expiry_ns = None;
        self.interval_ns = 0;
        self.expirations = 0;
    }

    /// Advances the monotonic clock to `now_ns` and returns the total pending expirations.
    pub fn tick(&mut self, now_ns: u64) -> u64 {
        if let Some(expiry) = self.next_expiry_ns {
            if now_ns >= expiry {
                if self.interval_ns == 0 {
                    self.expirations = self.expirations.saturating_add(1);
                    self.next_expiry_ns = None;
                } else {
                    let elapsed = now_ns - expiry;
                    let fired = 1 + (elapsed / self.interval_ns);
                    self.expirations = self.expirations.saturating_add(fired);
                    let advance = fired.saturating_mul(self.interval_ns);
                    self.next_expiry_ns = Some(expiry.saturating_add(advance));
                }
            }
        }
        self.expirations
    }

    /// Reads and resets the pending expiration count (`read(2)`).
    pub fn read(&mut self) -> Result<u64, EpollError> {
        if self.expirations == 0 {
            return Err(EpollError::WouldBlock);
        }
        let n = self.expirations;
        self.expirations = 0;
        Ok(n)
    }

    /// Computes current `epoll` readiness for this `timerfd`.
    pub fn readiness(&self) -> EpollFlags {
        if self.expirations > 0 {
            EpollFlags::In
        } else {
            EpollFlags::Empty
        }
    }
}

/// Identifies one end of a [`SocketPair`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SocketEnd {
    A,
    B,
}

/// Bidirectional in-memory `socketpair(2)` virtual file descriptor wrapper.
#[derive(Debug, Clone)]
pub struct SocketPair {
    /// Bytes waiting to be read by end A (written by B).
    a_rx: VecDeque<u8>,
    /// Bytes waiting to be read by end B (written by A).
    b_rx: VecDeque<u8>,
    capacity: usize,
    a_closed: bool,
    b_closed: bool,
}

impl SocketPair {
    /// Creates a connected `socketpair` with per-direction ring capacity `capacity`.
    pub fn new(capacity: usize) -> Result<Self, EpollError> {
        if capacity == 0 {
            return Err(EpollError::InvalidArg);
        }
        Ok(Self {
            a_rx: VecDeque::with_capacity(capacity),
            b_rx: VecDeque::with_capacity(capacity),
            capacity,
            a_closed: false,
            b_closed: false,
        })
    }

    /// Writes bytes from `end` to its peer.
    pub fn write(&mut self, end: SocketEnd, data: &[u8]) -> Result<usize, EpollError> {
        let (self_closed, peer_closed, peer_rx) = match end {
            SocketEnd::A => (self.a_closed, self.b_closed, &mut self.b_rx),
            SocketEnd::B => (self.b_closed, self.a_closed, &mut self.a_rx),
        };
        if self_closed {
            return Err(EpollError::InvalidFd);
        }
        if peer_closed {
            return Err(EpollError::BrokenPipe);
        }
        if data.is_empty() {
            return Ok(0);
        }
        let space = self.capacity.saturating_sub(peer_rx.len());
        if space == 0 {
            return Err(EpollError::WouldBlock);
        }
        let n = data.len().min(space);
        peer_rx.extend(&data[..n]);
        Ok(n)
    }

    /// Reads bytes received by `end`. Returns `Ok(0)` on peer EOF.
    pub fn read(&mut self, end: SocketEnd, buf: &mut [u8]) -> Result<usize, EpollError> {
        let (self_closed, peer_closed, rx) = match end {
            SocketEnd::A => (self.a_closed, self.b_closed, &mut self.a_rx),
            SocketEnd::B => (self.b_closed, self.a_closed, &mut self.b_rx),
        };
        if self_closed {
            return Err(EpollError::InvalidFd);
        }
        if rx.is_empty() {
            if peer_closed {
                return Ok(0);
            }
            return Err(EpollError::WouldBlock);
        }
        let n = buf.len().min(rx.len());
        for slot in buf.iter_mut().take(n) {
            *slot = rx.pop_front().unwrap();
        }
        Ok(n)
    }

    /// Closes one end of the socketpair.
    pub fn close(&mut self, end: SocketEnd) {
        match end {
            SocketEnd::A => self.a_closed = true,
            SocketEnd::B => self.b_closed = true,
        }
    }

    /// Computes current `epoll` readiness for `end`.
    pub fn readiness(&self, end: SocketEnd) -> EpollFlags {
        let (self_closed, peer_closed, rx, peer_rx) = match end {
            SocketEnd::A => (self.a_closed, self.b_closed, &self.a_rx, &self.b_rx),
            SocketEnd::B => (self.b_closed, self.a_closed, &self.b_rx, &self.a_rx),
        };
        if self_closed {
            return EpollFlags::Err;
        }
        let mut flags = EpollFlags::Empty;
        if !rx.is_empty() || peer_closed {
            flags |= EpollFlags::In;
        }
        if !peer_closed && peer_rx.len() < self.capacity {
            flags |= EpollFlags::Out;
        }
        if peer_closed {
            flags |= EpollFlags::Hup;
        }
        flags
    }
}

// ============================================================================
// Linux io_uring SQE/CQE -> SexOS zero-copy IPC v2 descriptor translation shim
// ============================================================================

/// Linux `IOSQE_IO_DRAIN`: wait for prior SQEs before starting this SQE.
pub const IOSQE_IO_DRAIN: u8 = 1 << 1;
/// Linux `IOSQE_IO_LINK`: link this SQE to the next SQE; abort remaining chain on error.
pub const IOSQE_IO_LINK: u8 = 1 << 2;
/// Linux `IOSQE_IO_HARDLINK`: link this SQE to the next SQE without aborting on error.
pub const IOSQE_IO_HARDLINK: u8 = 1 << 3;

/// Linux `io_uring` submission queue entry operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SqeOp {
    /// `IORING_OP_NOP`
    Nop,
    /// `IORING_OP_READ`
    Read { buf_addr: u64, len: u32, offset: u64 },
    /// `IORING_OP_WRITE`
    Write { buf_addr: u64, len: u32, offset: u64 },
    /// `IORING_OP_POLL_ADD`
    PollAdd { mask: EpollFlags },
    /// `IORING_OP_TIMEOUT`
    Timeout { timeout_ns: u64 },
    /// `IORING_OP_CLOSE`
    Close,
}

/// Linux `io_uring` submission queue entry (SQE).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sqe {
    pub op: SqeOp,
    pub fd: i32,
    pub flags: u8,
    pub user_data: u64,
}

impl Sqe {
    /// Creates a new SQE with default (zero) flags.
    pub const fn new(op: SqeOp, fd: i32, user_data: u64) -> Self {
        Self {
            op,
            fd,
            flags: 0,
            user_data,
        }
    }

    /// Sets `IOSQE_IO_LINK` on this SQE.
    pub const fn linked(mut self) -> Self {
        self.flags |= IOSQE_IO_LINK;
        self
    }

    /// Sets `IOSQE_IO_HARDLINK` on this SQE.
    pub const fn hardlinked(mut self) -> Self {
        self.flags |= IOSQE_IO_HARDLINK;
        self
    }
}

/// SexOS zero-copy IPC v2 descriptor opcode translated from a Linux `io_uring` SQE.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IpcV2Opcode {
    Nop,
    ZeroCopyRead,
    ZeroCopyWrite,
    PollRegister,
    TimerWait,
    ChannelClose,
}

/// SexOS zero-copy IPC v2 descriptor emitted by [`IoUringShim`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IpcV2Descriptor {
    /// Monotonic descriptor sequence number.
    pub seq: u64,
    /// Translated SexOS IPC v2 opcode.
    pub opcode: IpcV2Opcode,
    /// Target virtual fd / SexOS channel handle.
    pub channel_fd: i32,
    /// Guest buffer virtual address for zero-copy DMA/IPC lend (0 for non-buffer ops).
    pub buf_vaddr: u64,
    /// Transfer length in bytes.
    pub len: u32,
    /// File/stream offset.
    pub offset: u64,
    /// Auxiliary payload (`EpollFlags` bits for `PollRegister`, `timeout_ns` for `TimerWait`).
    pub aux: u64,
    /// Original Linux SQE `user_data` cookie.
    pub user_data: u64,
    /// Linked-chain identifier (0 if unlinked).
    pub chain_id: u32,
}

/// Linux `io_uring` completion queue entry (CQE).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cqe {
    pub user_data: u64,
    /// Non-negative result (bytes / 0) or negative Linux errno (e.g. `-ECANCELED`).
    pub res: i32,
    pub flags: u32,
}

/// Linux `io_uring` SQE/CQE translation ring backed by SexOS zero-copy IPC v2 descriptors.
#[derive(Debug)]
pub struct IoUringShim {
    sq: VecDeque<Sqe>,
    cq: VecDeque<Cqe>,
    ipc_ring: VecDeque<IpcV2Descriptor>,
    sq_capacity: usize,
    cq_capacity: usize,
    next_seq: u64,
    next_chain_id: u32,
}

impl IoUringShim {
    /// Creates a new `io_uring` shim with bounded SQ and CQ capacities.
    pub fn new(sq_capacity: usize, cq_capacity: usize) -> Result<Self, EpollError> {
        if sq_capacity == 0 || cq_capacity == 0 {
            return Err(EpollError::InvalidArg);
        }
        Ok(Self {
            sq: VecDeque::with_capacity(sq_capacity),
            cq: VecDeque::with_capacity(cq_capacity),
            ipc_ring: VecDeque::new(),
            sq_capacity,
            cq_capacity,
            next_seq: 1,
            next_chain_id: 1,
        })
    }

    /// Pushes an SQE onto the submission queue.
    pub fn push_sqe(&mut self, sqe: Sqe) -> Result<(), EpollError> {
        if self.sq.len() >= self.sq_capacity {
            return Err(EpollError::RingFull);
        }
        self.sq.push_back(sqe);
        Ok(())
    }

    /// Number of queued SQEs awaiting submission.
    pub fn pending_sqes(&self) -> usize {
        self.sq.len()
    }

    /// Number of posted CQEs awaiting reaping.
    pub fn pending_cqes(&self) -> usize {
        self.cq.len()
    }

    /// Translates a single Linux SQE into a SexOS zero-copy IPC v2 descriptor.
    fn translate_sqe(&mut self, sqe: Sqe, chain_id: u32) -> IpcV2Descriptor {
        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1);
        let (opcode, buf_vaddr, len, offset, aux) = match sqe.op {
            SqeOp::Nop => (IpcV2Opcode::Nop, 0, 0, 0, 0),
            SqeOp::Read {
                buf_addr,
                len,
                offset,
            } => (IpcV2Opcode::ZeroCopyRead, buf_addr, len, offset, 0),
            SqeOp::Write {
                buf_addr,
                len,
                offset,
            } => (IpcV2Opcode::ZeroCopyWrite, buf_addr, len, offset, 0),
            SqeOp::PollAdd { mask } => (IpcV2Opcode::PollRegister, 0, 0, 0, mask.bits() as u64),
            SqeOp::Timeout { timeout_ns } => (IpcV2Opcode::TimerWait, 0, 0, 0, timeout_ns),
            SqeOp::Close => (IpcV2Opcode::ChannelClose, 0, 0, 0, 0),
        };
        IpcV2Descriptor {
            seq,
            opcode,
            channel_fd: sqe.fd,
            buf_vaddr,
            len,
            offset,
            aux,
            user_data: sqe.user_data,
            chain_id,
        }
    }

    /// Submits all queued SQEs in order, translating each into a SexOS IPC v2 descriptor
    /// and posting ordered CQEs.
    ///
    /// Linked chains (`IOSQE_IO_LINK`): if any entry in a linked chain returns `res < 0`,
    /// all subsequent entries in that chain are NOT dispatched to `exec` and immediately
    /// post `Cqe { user_data, res: -ECANCELED, flags: 0 }`. `IOSQE_IO_HARDLINK` continues
    /// the chain even on error.
    ///
    /// Returns the number of SQEs consumed from the submission queue.
    pub fn submit_batch<F>(&mut self, mut exec: F) -> usize
    where
        F: FnMut(&IpcV2Descriptor) -> i32,
    {
        let mut consumed = 0usize;
        let mut in_chain = false;
        let mut active_chain_id = 0u32;
        let mut chain_aborted = false;

        while self.cq.len() < self.cq_capacity {
            let Some(sqe) = self.sq.pop_front() else {
                break;
            };
            consumed += 1;

            let starts_or_continues_soft = (sqe.flags & IOSQE_IO_LINK) != 0;
            let starts_or_continues_hard = (sqe.flags & IOSQE_IO_HARDLINK) != 0;
            let continues_chain = starts_or_continues_soft || starts_or_continues_hard;

            if !in_chain && continues_chain {
                in_chain = true;
                active_chain_id = self.next_chain_id;
                self.next_chain_id = self.next_chain_id.wrapping_add(1).max(1);
                chain_aborted = false;
            }

            let current_chain_id = if in_chain { active_chain_id } else { 0 };

            if in_chain && chain_aborted {
                self.cq.push_back(Cqe {
                    user_data: sqe.user_data,
                    res: -ECANCELED,
                    flags: 0,
                });
            } else {
                let desc = self.translate_sqe(sqe, current_chain_id);
                let res = exec(&desc);
                self.ipc_ring.push_back(desc);
                self.cq.push_back(Cqe {
                    user_data: sqe.user_data,
                    res,
                    flags: 0,
                });
                // Soft IOSQE_IO_LINK aborts the remainder of the chain on error.
                if in_chain && res < 0 && starts_or_continues_soft && !starts_or_continues_hard {
                    chain_aborted = true;
                }
            }

            if in_chain && !continues_chain {
                // Terminal entry of the linked chain reached.
                in_chain = false;
                active_chain_id = 0;
                chain_aborted = false;
            }
        }

        consumed
    }

    /// Pops the oldest CQE from the completion queue.
    pub fn pop_cqe(&mut self) -> Option<Cqe> {
        self.cq.pop_front()
    }

    /// Drains all posted CQEs in submission completion order.
    pub fn drain_cqes(&mut self) -> Vec<Cqe> {
        self.cq.drain(..).collect()
    }

    /// Drains all emitted SexOS zero-copy IPC v2 descriptors.
    pub fn drain_ipc_descriptors(&mut self) -> Vec<IpcV2Descriptor> {
        self.ipc_ring.drain(..).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn epoll_level_triggered_repeats_until_cleared() {
        let mut ep = EpollTable::new();
        ep.ctl(EpollCtl::Add, 3, EpollFlags::In, 0xAA).unwrap();
        assert!(ep.wait(8).is_empty());

        ep.set_ready(3, EpollFlags::In);
        let first = ep.wait(8);
        assert_eq!(first.len(), 1);
        assert_eq!(
            first[0],
            EpollEvent {
                fd: 3,
                events: EpollFlags::In,
                data: 0xAA,
            }
        );

        // Level-triggered: still ready, so wait() delivers again.
        let second = ep.wait(8);
        assert_eq!(second.len(), 1);
        assert_eq!(second[0].fd, 3);

        // Clearing readiness stops delivery.
        ep.clear_ready(3, EpollFlags::In);
        assert!(ep.wait(8).is_empty());
    }

    #[test]
    fn epoll_edge_triggered_delivers_only_on_rising_edge() {
        let mut ep = EpollTable::new();
        ep.ctl(EpollCtl::Add, 4, EpollFlags::In | EpollFlags::Et, 0xBB)
            .unwrap();

        // Rising edge 0 -> In delivers once.
        ep.set_ready(4, EpollFlags::In);
        let ev1 = ep.wait(8);
        assert_eq!(ev1.len(), 1);
        assert_eq!(ev1[0].events, EpollFlags::In);

        // Remains ready with no new edge -> must NOT re-deliver.
        assert!(ep.wait(8).is_empty());

        // Setting the same bit again is not a rising edge.
        ep.set_ready(4, EpollFlags::In);
        assert!(ep.wait(8).is_empty());

        // Drop readiness and raise again -> new rising edge delivers.
        ep.clear_ready(4, EpollFlags::In);
        assert!(ep.wait(8).is_empty());
        ep.set_ready(4, EpollFlags::In);
        let ev2 = ep.wait(8);
        assert_eq!(ev2.len(), 1);
        assert_eq!(ev2[0].data, 0xBB);
    }

    #[test]
    fn epoll_oneshot_disarms_until_mod() {
        let mut ep = EpollTable::new();
        ep.ctl(EpollCtl::Add, 5, EpollFlags::In | EpollFlags::Oneshot, 0xCC)
            .unwrap();
        assert_eq!(ep.is_armed(5), Some(true));

        ep.set_ready(5, EpollFlags::In);
        let ev1 = ep.wait(8);
        assert_eq!(ev1.len(), 1);
        assert_eq!(ep.is_armed(5), Some(false));

        // Even after readiness drops and rises again, it stays disarmed.
        ep.clear_ready(5, EpollFlags::In);
        ep.set_ready(5, EpollFlags::In);
        assert!(ep.wait(8).is_empty());

        // Re-arming with EpollCtl::Mod immediately makes it deliverable again.
        ep.ctl(EpollCtl::Mod, 5, EpollFlags::In | EpollFlags::Oneshot, 0xCD)
            .unwrap();
        assert_eq!(ep.is_armed(5), Some(true));
        let ev2 = ep.wait(8);
        assert_eq!(ev2.len(), 1);
        assert_eq!(ev2[0].data, 0xCD);
        assert_eq!(ep.is_armed(5), Some(false));
    }

    #[test]
    fn epoll_always_reports_err_and_hup_and_validates_ctl() {
        let mut ep = EpollTable::new();
        assert_eq!(
            ep.ctl(EpollCtl::Add, -1, EpollFlags::In, 0),
            Err(EpollError::InvalidFd)
        );
        ep.ctl(EpollCtl::Add, 7, EpollFlags::In, 77).unwrap();
        assert_eq!(
            ep.ctl(EpollCtl::Add, 7, EpollFlags::In, 77),
            Err(EpollError::AlreadyExists)
        );

        // HUP/ERR reported even though interest only requested In.
        ep.set_ready(7, EpollFlags::Hup | EpollFlags::Err);
        let ev = ep.wait(4);
        assert_eq!(ev.len(), 1);
        assert_eq!(ev[0].events, EpollFlags::Hup | EpollFlags::Err);

        ep.ctl(EpollCtl::Del, 7, EpollFlags::Empty, 0).unwrap();
        assert_eq!(
            ep.ctl(EpollCtl::Del, 7, EpollFlags::Empty, 0),
            Err(EpollError::NotFound)
        );
    }

    #[test]
    fn eventfd_counter_and_semaphore_modes_with_epoll() {
        let mut ep = EpollTable::new();
        let mut efd = EventFd::new(0, false).unwrap();
        ep.ctl(EpollCtl::Add, 10, EpollFlags::In, 10).unwrap();
        ep.sync_eventfd(10, &efd);
        assert!(ep.wait(4).is_empty());
        assert_eq!(efd.read(), Err(EpollError::WouldBlock));

        efd.write(3).unwrap();
        efd.write(4).unwrap();
        ep.sync_eventfd(10, &efd);
        assert_eq!(ep.wait(4).len(), 1);
        assert_eq!(efd.read().unwrap(), 7);
        ep.sync_eventfd(10, &efd);
        assert!(ep.wait(4).is_empty());

        // Semaphore mode decrements one-by-one.
        let mut sem = EventFd::new(2, true).unwrap();
        assert_eq!(sem.read().unwrap(), 1);
        assert_eq!(sem.counter(), 1);
        assert_eq!(sem.read().unwrap(), 1);
        assert_eq!(sem.read(), Err(EpollError::WouldBlock));
        assert_eq!(sem.write(u64::MAX), Err(EpollError::InvalidArg));
    }

    #[test]
    fn timerfd_periodic_and_oneshot_with_epoll() {
        let mut ep = EpollTable::new();
        let mut tfd = TimerFd::new();
        ep.ctl(EpollCtl::Add, 11, EpollFlags::In, 11).unwrap();

        tfd.set_time(1_000, 500, 250);
        assert_eq!(tfd.tick(1_499), 0);
        ep.sync_timerfd(11, &tfd);
        assert!(ep.wait(4).is_empty());

        // At t=2000: fired at 1500, 1750, 2000 => 3 expirations.
        assert_eq!(tfd.tick(2_000), 3);
        ep.sync_timerfd(11, &tfd);
        assert_eq!(ep.wait(4).len(), 1);
        assert_eq!(tfd.read().unwrap(), 3);
        ep.sync_timerfd(11, &tfd);
        assert!(ep.wait(4).is_empty());

        // One-shot timer disarms after first firing.
        tfd.set_time(3_000, 100, 0);
        assert_eq!(tfd.tick(3_500), 1);
        assert_eq!(tfd.read().unwrap(), 1);
        assert_eq!(tfd.tick(9_000), 0);
    }

    #[test]
    fn socketpair_bidirectional_io_hup_and_epoll() {
        let mut ep = EpollTable::new();
        let mut pair = SocketPair::new(8).unwrap();
        ep.ctl(EpollCtl::Add, 20, EpollFlags::In, 20).unwrap();
        ep.ctl(EpollCtl::Add, 21, EpollFlags::In, 21).unwrap();
        ep.sync_socketpair(20, 21, &pair);
        assert!(ep.wait(4).is_empty());

        // A writes 5 bytes -> B becomes readable.
        assert_eq!(pair.write(SocketEnd::A, b"hello").unwrap(), 5);
        ep.sync_socketpair(20, 21, &pair);
        let ev = ep.wait(4);
        assert_eq!(ev.len(), 1);
        assert_eq!(ev[0].fd, 21);

        let mut buf = [0u8; 8];
        let n = pair.read(SocketEnd::B, &mut buf).unwrap();
        assert_eq!(&buf[..n], b"hello");

        // Closing A signals HUP + EOF (In) on B, and writing from B yields BrokenPipe.
        pair.close(SocketEnd::A);
        ep.sync_socketpair(20, 21, &pair);
        let ev_hup = ep.wait(4);
        assert!(ev_hup
            .iter()
            .any(|e| e.fd == 21 && e.events.contains(EpollFlags::Hup | EpollFlags::In)));
        assert_eq!(pair.read(SocketEnd::B, &mut buf).unwrap(), 0);
        assert_eq!(pair.write(SocketEnd::B, b"x"), Err(EpollError::BrokenPipe));
    }

    #[test]
    fn io_uring_translates_to_ipc_v2_and_aborts_linked_chain_on_error() {
        let mut ring = IoUringShim::new(16, 16).unwrap();

        // Chain 1: Read (ok) -> Write (fails with -EPIPE) -> Close (must be -ECANCELED)
        ring.push_sqe(
            Sqe::new(
                SqeOp::Read {
                    buf_addr: 0x1000,
                    len: 64,
                    offset: 0,
                },
                3,
                101,
            )
            .linked(),
        )
        .unwrap();
        ring.push_sqe(
            Sqe::new(
                SqeOp::Write {
                    buf_addr: 0x2000,
                    len: 64,
                    offset: 0,
                },
                4,
                102,
            )
            .linked(),
        )
        .unwrap();
        ring.push_sqe(Sqe::new(SqeOp::Close, 4, 103)).unwrap();

        // Independent SQE after the aborted chain must still execute normally.
        ring.push_sqe(Sqe::new(SqeOp::Nop, -1, 200)).unwrap();

        let mut dispatched = vec![];
        let count = ring.submit_batch(|desc| {
            dispatched.push(desc.user_data);
            match desc.opcode {
                IpcV2Opcode::ZeroCopyRead => desc.len as i32,
                IpcV2Opcode::ZeroCopyWrite => -EPIPE,
                IpcV2Opcode::Nop => 0,
                _ => 0,
            }
        });
        assert_eq!(count, 4);
        // Entry 103 was never dispatched to the IPC v2 layer because 102 failed.
        assert_eq!(dispatched, vec![101, 102, 200]);

        let cqes = ring.drain_cqes();
        assert_eq!(
            cqes,
            vec![
                Cqe {
                    user_data: 101,
                    res: 64,
                    flags: 0,
                },
                Cqe {
                    user_data: 102,
                    res: -EPIPE,
                    flags: 0,
                },
                Cqe {
                    user_data: 103,
                    res: -ECANCELED,
                    flags: 0,
                },
                Cqe {
                    user_data: 200,
                    res: 0,
                    flags: 0,
                },
            ]
        );

        let descs = ring.drain_ipc_descriptors();
        assert_eq!(descs.len(), 3);
        assert_eq!(descs[0].opcode, IpcV2Opcode::ZeroCopyRead);
        assert_eq!(descs[0].buf_vaddr, 0x1000);
        assert_eq!(descs[0].chain_id, descs[1].chain_id);
        assert_ne!(descs[0].chain_id, 0);
        assert_eq!(descs[2].opcode, IpcV2Opcode::Nop);
        assert_eq!(descs[2].chain_id, 0);
    }

    #[test]
    fn io_uring_hardlink_continues_after_error() {
        let mut ring = IoUringShim::new(8, 8).unwrap();
        ring.push_sqe(Sqe::new(SqeOp::Timeout { timeout_ns: 500 }, -1, 1).hardlinked())
            .unwrap();
        ring.push_sqe(
            Sqe::new(
                SqeOp::PollAdd {
                    mask: EpollFlags::In,
                },
                9,
                2,
            ),
        )
        .unwrap();

        ring.submit_batch(|desc| match desc.opcode {
            IpcV2Opcode::TimerWait => -ETIME,
            IpcV2Opcode::PollRegister => 0,
            _ => 0,
        });

        let cqes = ring.drain_cqes();
        assert_eq!(cqes.len(), 2);
        assert_eq!(cqes[0].res, -ETIME);
        assert_eq!(cqes[1].res, 0);
    }
}
