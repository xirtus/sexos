// SPDX-License-Identifier: GPL-3.0-only
//! Zero-NIC loopback TCP stream ring and HTTP/1.1 keep-alive connection pool
//! for `sexnet`.
//!
//! - [`LoopbackTable`]: Bypasses Ethernet framing, IP/TCP headers, checksums,
//!   and NIC descriptors for same-machine `127.0.0.0/8` and `::1` TCP streams.
//!   Each connected stream owns two lazily-allocated 16 KiB ring buffers
//!   (client→server and server→client) with exact FIFO ordering, backpressure,
//!   and half-close (`shutdown`) semantics.
//! - [`KeepAlivePool`]: Bounded idle connection pool keyed by `(addr, port,
//!   tls, sni_hash)` with per-origin caps, LIFO warm-connection reuse, and
//!   idle-timeout eviction.

extern crate alloc;

use alloc::vec::Vec;

/// Ring buffer capacity per direction (16 KiB).
pub const RING_CAPACITY: usize = 16 * 1024;
/// Maximum concurrent loopback listeners.
pub const MAX_LISTENERS: usize = 32;
/// Pending accept queue depth per listener.
pub const ACCEPT_BACKLOG: usize = 16;
/// Maximum concurrent loopback streams.
pub const MAX_STREAMS: usize = 64;

/// Maximum idle connections held in [`KeepAlivePool`].
pub const MAX_POOLED_CONNS: usize = 32;
/// Maximum idle connections per `(origin, port, tls)`.
pub const MAX_PER_ORIGIN: usize = 4;
/// Default idle timeout for pooled connections (30 seconds at 1 kHz ticks).
pub const DEFAULT_IDLE_TIMEOUT_TICKS: u64 = 30_000;

/// Returns true if an IPv4 address is in `127.0.0.0/8`.
#[inline]
pub const fn is_loopback_v4(addr: [u8; 4]) -> bool {
    addr[0] == 127
}

/// Returns true if an IPv6 address is `::1`.
#[inline]
pub const fn is_loopback_v6(addr: [u8; 16]) -> bool {
    addr[0] == 0
        && addr[1] == 0
        && addr[2] == 0
        && addr[3] == 0
        && addr[4] == 0
        && addr[5] == 0
        && addr[6] == 0
        && addr[7] == 0
        && addr[8] == 0
        && addr[9] == 0
        && addr[10] == 0
        && addr[11] == 0
        && addr[12] == 0
        && addr[13] == 0
        && addr[14] == 0
        && addr[15] == 1
}

/// Side of a loopback stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Client,
    Server,
}

/// Opaque handle to one endpoint of a loopback stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoopbackHandle {
    pub stream_id: u16,
    pub generation: u32,
    pub side: Side,
}

/// Connection state matching `sex_net::OpenState`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoopbackState {
    Open,
    PeerClosed,
    Closed,
}

/// Error returned by loopback I/O operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoopbackError {
    Closed,
    InvalidHandle,
}

/// Diagnostic counters for the loopback fast-path.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LoopbackStats {
    pub connections: u64,
    pub bytes_transferred: u64,
    pub backpressure_events: u64,
    pub active_streams: usize,
    pub active_listeners: usize,
}

/// Bounded FIFO byte ring buffer backed by a lazily allocated `Vec<u8>`.
struct ByteRing {
    buf: Vec<u8>,
    head: usize,
    len: usize,
}

impl ByteRing {
    const fn empty() -> Self {
        Self {
            buf: Vec::new(),
            head: 0,
            len: 0,
        }
    }

    fn allocate(capacity: usize) -> Option<Self> {
        let mut buf = Vec::new();
        buf.try_reserve_exact(capacity).ok()?;
        buf.resize(capacity, 0);
        Some(Self {
            buf,
            head: 0,
            len: 0,
        })
    }

    #[inline]
    fn capacity(&self) -> usize {
        self.buf.len()
    }

    #[inline]
    fn is_empty(&self) -> bool {
        self.len == 0
    }

    #[inline]
    fn free_space(&self) -> usize {
        self.capacity().saturating_sub(self.len)
    }

    fn push(&mut self, data: &[u8]) -> usize {
        let cap = self.capacity();
        if cap == 0 || data.is_empty() {
            return 0;
        }
        let n = data.len().min(cap - self.len);
        if n == 0 {
            return 0;
        }
        let tail = (self.head + self.len) % cap;
        let first = n.min(cap - tail);
        self.buf[tail..tail + first].copy_from_slice(&data[..first]);
        let second = n - first;
        if second > 0 {
            self.buf[..second].copy_from_slice(&data[first..n]);
        }
        self.len += n;
        n
    }

    fn pop(&mut self, out: &mut [u8]) -> usize {
        let cap = self.capacity();
        if cap == 0 || out.is_empty() || self.len == 0 {
            return 0;
        }
        let n = out.len().min(self.len);
        let first = n.min(cap - self.head);
        out[..first].copy_from_slice(&self.buf[self.head..self.head + first]);
        let second = n - first;
        if second > 0 {
            out[first..n].copy_from_slice(&self.buf[..second]);
        }
        self.head = (self.head + n) % cap;
        self.len -= n;
        if self.len == 0 {
            self.head = 0;
        }
        n
    }

    fn clear(&mut self) {
        self.head = 0;
        self.len = 0;
    }
}

struct LoopbackStream {
    active: bool,
    generation: u32,
    ipv6: bool,
    client_port: u16,
    client_tx_closed: bool,
    client_closed: bool,
    server_tx_closed: bool,
    server_closed: bool,
    c2s: ByteRing,
    s2c: ByteRing,
}

impl LoopbackStream {
    const fn empty() -> Self {
        Self {
            active: false,
            generation: 0,
            ipv6: false,
            client_port: 0,
            client_tx_closed: false,
            client_closed: false,
            server_tx_closed: false,
            server_closed: false,
            c2s: ByteRing::empty(),
            s2c: ByteRing::empty(),
        }
    }
}

#[derive(Clone, Copy)]
struct Listener {
    active: bool,
    port: u16,
    owner_slot: usize,
    queue: [(u16, u32); ACCEPT_BACKLOG],
    q_head: usize,
    q_len: usize,
}

impl Listener {
    const EMPTY: Self = Self {
        active: false,
        port: 0,
        owner_slot: 0,
        queue: [(0, 0); ACCEPT_BACKLOG],
        q_head: 0,
        q_len: 0,
    };

    fn push(&mut self, entry: (u16, u32)) -> bool {
        if self.q_len >= ACCEPT_BACKLOG {
            return false;
        }
        let tail = (self.q_head + self.q_len) % ACCEPT_BACKLOG;
        self.queue[tail] = entry;
        self.q_len += 1;
        true
    }

    fn pop(&mut self) -> Option<(u16, u32)> {
        if self.q_len == 0 {
            return None;
        }
        let item = self.queue[self.q_head];
        self.q_head = (self.q_head + 1) % ACCEPT_BACKLOG;
        self.q_len -= 1;
        if self.q_len == 0 {
            self.q_head = 0;
        }
        Some(item)
    }
}

/// Zero-NIC loopback TCP stream table.
pub struct LoopbackTable {
    listeners: [Listener; MAX_LISTENERS],
    streams: [LoopbackStream; MAX_STREAMS],
    next_ephemeral: u16,
    connections: u64,
    bytes_transferred: u64,
    backpressure_events: u64,
    active_streams: usize,
    active_listeners: usize,
}

impl LoopbackTable {
    /// Creates an empty loopback table (zero heap allocation until streams connect).
    pub const fn new() -> Self {
        Self {
            listeners: [Listener::EMPTY; MAX_LISTENERS],
            streams: [const { LoopbackStream::empty() }; MAX_STREAMS],
            next_ephemeral: 49152,
            connections: 0,
            bytes_transferred: 0,
            backpressure_events: 0,
            active_streams: 0,
            active_listeners: 0,
        }
    }

    /// Registers a listener on `port` owned by `owner_slot`.
    pub fn listen(&mut self, port: u16, owner_slot: usize) -> bool {
        if port == 0 {
            return false;
        }
        // Reject duplicate listener on the same port.
        if self.listeners.iter().any(|l| l.active && l.port == port) {
            return false;
        }
        let Some(slot) = self.listeners.iter_mut().find(|l| !l.active) else {
            return false;
        };
        *slot = Listener {
            active: true,
            port,
            owner_slot,
            queue: [(0, 0); ACCEPT_BACKLOG],
            q_head: 0,
            q_len: 0,
        };
        self.active_listeners += 1;
        true
    }

    /// Transfers an active listener on `port` from `old_slot` to `new_slot`
    /// (used by `web.rs` `ACCEPT` when a fresh flow takes over listening).
    pub fn transfer_listener(&mut self, port: u16, old_slot: usize, new_slot: usize) {
        if let Some(l) = self
            .listeners
            .iter_mut()
            .find(|l| l.active && l.port == port && l.owner_slot == old_slot)
        {
            l.owner_slot = new_slot;
        }
    }

    /// Removes the listener on `port` owned by `owner_slot`, closing any
    /// unaccepted queued streams cleanly.
    pub fn unlisten(&mut self, port: u16, owner_slot: usize) {
        let Some(idx) = self
            .listeners
            .iter()
            .position(|l| l.active && l.port == port && l.owner_slot == owner_slot)
        else {
            return;
        };
        while let Some((sid, gen)) = self.listeners[idx].pop() {
            let s = &mut self.streams[sid as usize];
            if s.active && s.generation == gen {
                s.server_tx_closed = true;
                s.server_closed = true;
                if s.client_closed {
                    self.recycle_stream(sid as usize);
                }
            }
        }
        self.listeners[idx].active = false;
        self.active_listeners = self.active_listeners.saturating_sub(1);
    }

    /// Returns true if a loopback listener is currently active on `port`.
    pub fn has_listener(&self, port: u16) -> bool {
        port != 0 && self.listeners.iter().any(|l| l.active && l.port == port)
    }

    /// Returns true if `owner_slot` listening on `port` has a pending loopback connection.
    pub fn has_pending(&self, port: u16, owner_slot: usize) -> bool {
        self.listeners
            .iter()
            .any(|l| l.active && l.port == port && l.owner_slot == owner_slot && l.q_len > 0)
    }

    /// Connects a client to a local listener on `port` in 0-RTT without touching the NIC.
    pub fn connect(&mut self, port: u16, ipv6: bool) -> Option<LoopbackHandle> {
        let l_idx = self
            .listeners
            .iter()
            .position(|l| l.active && l.port == port)?;
        if self.listeners[l_idx].q_len >= ACCEPT_BACKLOG {
            return None;
        }
        let s_idx = self.streams.iter().position(|s| !s.active)?;
        let c2s = if self.streams[s_idx].c2s.capacity() == RING_CAPACITY {
            let mut r = core::mem::replace(&mut self.streams[s_idx].c2s, ByteRing::empty());
            r.clear();
            r
        } else {
            ByteRing::allocate(RING_CAPACITY)?
        };
        let s2c = if self.streams[s_idx].s2c.capacity() == RING_CAPACITY {
            let mut r = core::mem::replace(&mut self.streams[s_idx].s2c, ByteRing::empty());
            r.clear();
            r
        } else {
            ByteRing::allocate(RING_CAPACITY)?
        };

        let gen = self.streams[s_idx].generation.wrapping_add(1).max(1);
        let client_port = self.alloc_ephemeral();
        self.streams[s_idx] = LoopbackStream {
            active: true,
            generation: gen,
            ipv6,
            client_port,
            client_tx_closed: false,
            client_closed: false,
            server_tx_closed: false,
            server_closed: false,
            c2s,
            s2c,
        };
        let ok = self.listeners[l_idx].push((s_idx as u16, gen));
        debug_assert!(ok);
        self.active_streams += 1;
        self.connections = self.connections.saturating_add(1);

        Some(LoopbackHandle {
            stream_id: s_idx as u16,
            generation: gen,
            side: Side::Client,
        })
    }

    /// Accepts the next pending loopback connection for `(port, owner_slot)`.
    /// Returns `(server_handle, ipv6, client_ephemeral_port)`.
    pub fn accept(&mut self, port: u16, owner_slot: usize) -> Option<(LoopbackHandle, bool, u16)> {
        let l_idx = self
            .listeners
            .iter()
            .position(|l| l.active && l.port == port && l.owner_slot == owner_slot)?;
        let (sid, gen) = self.listeners[l_idx].pop()?;
        let s = &self.streams[sid as usize];
        if !s.active || s.generation != gen {
            return None;
        }
        Some((
            LoopbackHandle {
                stream_id: sid,
                generation: gen,
                side: Side::Server,
            },
            s.ipv6,
            s.client_port,
        ))
    }

    /// Writes bytes directly into the peer's receive ring.
    /// Returns `Ok(0)` when the ring is full (backpressure).
    pub fn send(&mut self, handle: LoopbackHandle, data: &[u8]) -> Result<usize, LoopbackError> {
        let s = self.stream_mut(handle).ok_or(LoopbackError::InvalidHandle)?;
        let (my_tx_closed, peer_closed, ring) = match handle.side {
            Side::Client => (s.client_tx_closed, s.server_closed, &mut s.c2s),
            Side::Server => (s.server_tx_closed, s.client_closed, &mut s.s2c),
        };
        if my_tx_closed || peer_closed {
            return Err(LoopbackError::Closed);
        }
        if data.is_empty() {
            return Ok(0);
        }
        if ring.free_space() == 0 {
            self.backpressure_events = self.backpressure_events.saturating_add(1);
            return Ok(0);
        }
        let n = ring.push(data);
        self.bytes_transferred = self.bytes_transferred.saturating_add(n as u64);
        Ok(n)
    }

    /// Reads bytes directly from our receive ring.
    pub fn recv(&mut self, handle: LoopbackHandle, out: &mut [u8]) -> Result<usize, LoopbackError> {
        let s = self.stream_mut(handle).ok_or(LoopbackError::InvalidHandle)?;
        let ring = match handle.side {
            Side::Client => &mut s.s2c,
            Side::Server => &mut s.c2s,
        };
        Ok(ring.pop(out))
    }

    /// Queries the current state of `handle`.
    pub fn state(&self, handle: LoopbackHandle) -> LoopbackState {
        let Some(s) = self.stream(handle) else {
            return LoopbackState::Closed;
        };
        let (my_closed, peer_tx_closed, rx_empty) = match handle.side {
            Side::Client => (s.client_closed, s.server_tx_closed, s.s2c.is_empty()),
            Side::Server => (s.server_closed, s.client_tx_closed, s.c2s.is_empty()),
        };
        if my_closed {
            LoopbackState::Closed
        } else if peer_tx_closed && rx_empty {
            LoopbackState::PeerClosed
        } else {
            LoopbackState::Open
        }
    }

    /// Half-closes the transmit direction of `handle`.
    pub fn shutdown(&mut self, handle: LoopbackHandle) {
        let Some(s) = self.stream_mut(handle) else {
            return;
        };
        match handle.side {
            Side::Client => s.client_tx_closed = true,
            Side::Server => s.server_tx_closed = true,
        }
    }

    /// Closes `handle` and recycles the stream once both endpoints are closed.
    pub fn close(&mut self, handle: LoopbackHandle) {
        let idx = handle.stream_id as usize;
        let Some(s) = self.stream_mut(handle) else {
            return;
        };
        match handle.side {
            Side::Client => {
                s.client_tx_closed = true;
                s.client_closed = true;
            }
            Side::Server => {
                s.server_tx_closed = true;
                s.server_closed = true;
            }
        }
        if s.client_closed && s.server_closed {
            self.recycle_stream(idx);
        }
    }

    /// Resets all listeners and active streams (e.g. on service link reset).
    pub fn clear(&mut self) {
        for l in self.listeners.iter_mut() {
            l.active = false;
            l.q_head = 0;
            l.q_len = 0;
        }
        for s in self.streams.iter_mut() {
            s.active = false;
            s.c2s.clear();
            s.s2c.clear();
        }
        self.active_listeners = 0;
        self.active_streams = 0;
    }

    /// Returns diagnostic counters.
    pub fn stats(&self) -> LoopbackStats {
        LoopbackStats {
            connections: self.connections,
            bytes_transferred: self.bytes_transferred,
            backpressure_events: self.backpressure_events,
            active_streams: self.active_streams,
            active_listeners: self.active_listeners,
        }
    }

    fn alloc_ephemeral(&mut self) -> u16 {
        let port = self.next_ephemeral;
        self.next_ephemeral = if self.next_ephemeral == u16::MAX {
            49152
        } else {
            self.next_ephemeral + 1
        };
        port
    }

    #[inline]
    fn stream(&self, handle: LoopbackHandle) -> Option<&LoopbackStream> {
        let s = self.streams.get(handle.stream_id as usize)?;
        if s.active && s.generation == handle.generation {
            Some(s)
        } else {
            None
        }
    }

    #[inline]
    fn stream_mut(&mut self, handle: LoopbackHandle) -> Option<&mut LoopbackStream> {
        let s = self.streams.get_mut(handle.stream_id as usize)?;
        if s.active && s.generation == handle.generation {
            Some(s)
        } else {
            None
        }
    }

    fn recycle_stream(&mut self, idx: usize) {
        let s = &mut self.streams[idx];
        if s.active {
            s.active = false;
            s.c2s.clear();
            s.s2c.clear();
            self.active_streams = self.active_streams.saturating_sub(1);
        }
    }
}

// ── HTTP/1.1 Keep-Alive Connection Pool ─────────────────────────────────────

const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// Computes a case-insensitive 64-bit FNV-1a hash of an ASCII hostname.
#[inline]
pub const fn hash_host_ci(host: &[u8]) -> u64 {
    let mut h = FNV_OFFSET_BASIS;
    let mut i = 0;
    while i < host.len() {
        let mut b = host[i];
        if b >= b'A' && b <= b'Z' {
            b += 32;
        }
        h ^= b as u64;
        h = h.wrapping_mul(FNV_PRIME);
        i += 1;
    }
    h
}

/// Origin identity for HTTP/1.1 keep-alive connection reuse.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PoolKey {
    /// `4` for IPv4, `6` for IPv6.
    pub family: u8,
    /// IPv4 in `addr[..4]` (rest zeroed) or full IPv6 address.
    pub addr: [u8; 16],
    /// Remote TCP port.
    pub port: u16,
    /// Whether this flow carries an established TLS session.
    pub tls: bool,
    /// Case-insensitive FNV-1a hash of the TLS SNI hostname (0 for plaintext).
    pub sni_hash: u64,
}

impl PoolKey {
    pub const fn v4(ip: [u8; 4], port: u16, tls: bool, sni_hash: u64) -> Self {
        let mut addr = [0u8; 16];
        addr[0] = ip[0];
        addr[1] = ip[1];
        addr[2] = ip[2];
        addr[3] = ip[3];
        Self {
            family: 4,
            addr,
            port,
            tls,
            sni_hash,
        }
    }

    pub const fn v6(addr: [u8; 16], port: u16, tls: bool, sni_hash: u64) -> Self {
        Self {
            family: 6,
            addr,
            port,
            tls,
            sni_hash,
        }
    }

    pub const fn with_tls(mut self, sni: &[u8]) -> Self {
        self.tls = true;
        self.sni_hash = hash_host_ci(sni);
        self
    }
}

/// Diagnostic counters for [`KeepAlivePool`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PoolStats {
    pub hits: u64,
    pub misses: u64,
    pub parked: u64,
    pub evicted_timeout: u64,
    pub evicted_lru: u64,
    pub active: usize,
}

#[derive(Clone, Copy)]
struct PooledConn {
    occupied: bool,
    flow_idx: usize,
    key: PoolKey,
    parked_at: u64,
    seq: u64,
}

impl PooledConn {
    const EMPTY: Self = Self {
        occupied: false,
        flow_idx: 0,
        key: PoolKey::v4([0; 4], 0, false, 0),
        parked_at: 0,
        seq: 0,
    };
}

/// Bounded HTTP/1.1 keep-alive connection pool with LIFO reuse and idle-timeout eviction.
pub struct KeepAlivePool {
    entries: [PooledConn; MAX_POOLED_CONNS],
    idle_timeout_ticks: u64,
    seq: u64,
    active: usize,
    hits: u64,
    misses: u64,
    parked: u64,
    evicted_timeout: u64,
    evicted_lru: u64,
}

impl KeepAlivePool {
    pub const fn new() -> Self {
        Self::with_timeout(DEFAULT_IDLE_TIMEOUT_TICKS)
    }

    pub const fn with_timeout(idle_timeout_ticks: u64) -> Self {
        Self {
            entries: [PooledConn::EMPTY; MAX_POOLED_CONNS],
            idle_timeout_ticks,
            seq: 0,
            active: 0,
            hits: 0,
            misses: 0,
            parked: 0,
            evicted_timeout: 0,
            evicted_lru: 0,
        }
    }

    /// Acquires the most-recently-parked non-expired flow matching `key`.
    pub fn acquire(&mut self, key: &PoolKey, now_ticks: u64) -> Option<usize> {
        let mut best_idx = None;
        let mut best_seq = 0u64;
        for (i, e) in self.entries.iter().enumerate() {
            if !e.occupied {
                continue;
            }
            if now_ticks.saturating_sub(e.parked_at) >= self.idle_timeout_ticks {
                continue;
            }
            if e.key == *key && e.seq >= best_seq {
                best_seq = e.seq;
                best_idx = Some(i);
            }
        }
        if let Some(i) = best_idx {
            let flow = self.entries[i].flow_idx;
            self.entries[i].occupied = false;
            self.active = self.active.saturating_sub(1);
            self.hits = self.hits.saturating_add(1);
            Some(flow)
        } else {
            self.misses = self.misses.saturating_add(1);
            None
        }
    }

    /// Parks an idle `flow_idx` for `key`. If the per-origin limit or global
    /// capacity is reached, evicts the oldest matching/global entry and returns
    /// its `flow_idx` so the caller can close it.
    pub fn park(&mut self, flow_idx: usize, key: PoolKey, now_ticks: u64) -> Option<usize> {
        // Avoid duplicate registration of the same flow.
        if self.entries.iter().any(|e| e.occupied && e.flow_idx == flow_idx) {
            return None;
        }

        // Check per-origin cap first.
        let mut origin_count = 0usize;
        let mut oldest_origin: Option<(usize, u64)> = None;
        let mut free_slot = None;
        let mut oldest_global: Option<(usize, u64)> = None;

        for (i, e) in self.entries.iter().enumerate() {
            if !e.occupied {
                if free_slot.is_none() {
                    free_slot = Some(i);
                }
                continue;
            }
            if oldest_global.is_none_or(|(_, seq)| e.seq < seq) {
                oldest_global = Some((i, e.seq));
            }
            if e.key == key {
                origin_count += 1;
                if oldest_origin.is_none_or(|(_, seq)| e.seq < seq) {
                    oldest_origin = Some((i, e.seq));
                }
            }
        }

        let (slot_idx, evicted) = if origin_count >= MAX_PER_ORIGIN {
            let (i, _) = oldest_origin.unwrap();
            let old_flow = self.entries[i].flow_idx;
            self.evicted_lru = self.evicted_lru.saturating_add(1);
            (i, Some(old_flow))
        } else if let Some(i) = free_slot {
            self.active += 1;
            (i, None)
        } else {
            let (i, _) = oldest_global.unwrap();
            let old_flow = self.entries[i].flow_idx;
            self.evicted_lru = self.evicted_lru.saturating_add(1);
            (i, Some(old_flow))
        };

        self.seq = self.seq.wrapping_add(1).max(1);
        self.entries[slot_idx] = PooledConn {
            occupied: true,
            flow_idx,
            key,
            parked_at: now_ticks,
            seq: self.seq,
        };
        self.parked = self.parked.saturating_add(1);
        evicted
    }

    /// Evicts all entries that have been idle for at least `idle_timeout_ticks`,
    /// writing evicted `flow_idx` values into `out` and returning the count.
    pub fn evict_expired(&mut self, now_ticks: u64, out: &mut [usize]) -> usize {
        let mut count = 0;
        for e in self.entries.iter_mut() {
            if !e.occupied {
                continue;
            }
            if now_ticks.saturating_sub(e.parked_at) >= self.idle_timeout_ticks {
                if count >= out.len() {
                    break;
                }
                out[count] = e.flow_idx;
                count += 1;
                e.occupied = false;
                self.active = self.active.saturating_sub(1);
                self.evicted_timeout = self.evicted_timeout.saturating_add(1);
            }
        }
        count
    }

    /// Removes a specific `flow_idx` from the pool (e.g. if the remote peer closed it).
    pub fn remove_flow(&mut self, flow_idx: usize) -> bool {
        for e in self.entries.iter_mut() {
            if e.occupied && e.flow_idx == flow_idx {
                e.occupied = false;
                self.active = self.active.saturating_sub(1);
                return true;
            }
        }
        false
    }

    /// Clears all entries from the pool.
    pub fn clear(&mut self) {
        for e in self.entries.iter_mut() {
            e.occupied = false;
        }
        self.active = 0;
    }

    /// Returns diagnostic counters.
    pub fn stats(&self) -> PoolStats {
        PoolStats {
            hits: self.hits,
            misses: self.misses,
            parked: self.parked,
            evicted_timeout: self.evicted_timeout,
            evicted_lru: self.evicted_lru,
            active: self.active,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_address_detection() {
        assert!(is_loopback_v4([127, 0, 0, 1]));
        assert!(is_loopback_v4([127, 42, 0, 9]));
        assert!(!is_loopback_v4([10, 0, 0, 1]));
        assert!(!is_loopback_v4([192, 168, 1, 1]));

        let mut v6 = [0u8; 16];
        v6[15] = 1;
        assert!(is_loopback_v6(v6));
        v6[15] = 2;
        assert!(!is_loopback_v6(v6));
    }

    #[test]
    fn loopback_bidirectional_order_and_wraparound() {
        let mut lb = LoopbackTable::new();
        assert!(lb.listen(8080, 1));
        assert!(lb.has_listener(8080));
        // Duplicate listener on same port rejected.
        assert!(!lb.listen(8080, 2));

        let client = lb.connect(8080, false).expect("connect");
        assert!(lb.has_pending(8080, 1));
        let (server, ipv6, peer_port) = lb.accept(8080, 1).expect("accept");
        assert!(!ipv6);
        assert!(peer_port >= 49152);
        assert_eq!(lb.state(client), LoopbackState::Open);
        assert_eq!(lb.state(server), LoopbackState::Open);

        // Stream 128 KiB (8x ring capacity) across both directions to exercise wrap-around.
        let mut sent_total = 0usize;
        let mut recv_buf = Vec::new();
        let mut chunk = [0u8; 3000];
        let mut rx = [0u8; 1777];

        for round in 0..45u8 {
            for (i, b) in chunk.iter_mut().enumerate() {
                *b = round.wrapping_add((i & 0xFF) as u8);
            }
            let mut off = 0;
            while off < chunk.len() {
                let w = lb.send(client, &chunk[off..]).unwrap();
                off += w;
                sent_total += w;
                let r = lb.recv(server, &mut rx).unwrap();
                recv_buf.extend_from_slice(&rx[..r]);
            }
        }
        loop {
            let r = lb.recv(server, &mut rx).unwrap();
            if r == 0 {
                break;
            }
            recv_buf.extend_from_slice(&rx[..r]);
        }

        assert_eq!(recv_buf.len(), sent_total);
        // Verify exact byte-for-byte FIFO ordering.
        for round in 0..45u8 {
            let base = round as usize * 3000;
            for i in 0..3000 {
                let expected = round.wrapping_add((i & 0xFF) as u8);
                assert_eq!(recv_buf[base + i], expected);
            }
        }

        // Server reply back to client.
        assert_eq!(lb.send(server, b"HTTP/1.1 200 OK\r\n\r\n").unwrap(), 19);
        let mut reply = [0u8; 32];
        let n = lb.recv(client, &mut reply).unwrap();
        assert_eq!(&reply[..n], b"HTTP/1.1 200 OK\r\n\r\n");

        lb.close(client);
        lb.close(server);
        assert_eq!(lb.stats().active_streams, 0);
    }

    #[test]
    fn loopback_backpressure_and_half_close() {
        let mut lb = LoopbackTable::new();
        assert!(lb.listen(9000, 3));
        let client = lb.connect(9000, true).unwrap();
        let (server, ipv6, _) = lb.accept(9000, 3).unwrap();
        assert!(ipv6);

        // Fill the entire 16 KiB ring.
        let payload = vec![0xABu8; RING_CAPACITY];
        assert_eq!(lb.send(client, &payload).unwrap(), RING_CAPACITY);
        // Next send returns Ok(0) (backpressure, no data loss).
        assert_eq!(lb.send(client, b"overflow").unwrap(), 0);
        assert_eq!(lb.stats().backpressure_events, 1);

        // Client half-closes its TX while 16 KiB is still unread by server.
        lb.shutdown(client);
        assert_eq!(lb.send(client, b"nope"), Err(LoopbackError::Closed));
        // Server still sees Open until all buffered bytes are drained!
        assert_eq!(lb.state(server), LoopbackState::Open);

        let mut drain = vec![0u8; RING_CAPACITY];
        let n = lb.recv(server, &mut drain).unwrap();
        assert_eq!(n, RING_CAPACITY);
        assert!(drain.iter().all(|&b| b == 0xAB));
        // Now that ring is empty and client shut down TX, server sees PeerClosed.
        assert_eq!(lb.state(server), LoopbackState::PeerClosed);

        // Server can still send back to client after client's half-close!
        assert_eq!(lb.send(server, b"bye").unwrap(), 3);
        let mut buf = [0u8; 8];
        assert_eq!(lb.recv(client, &mut buf).unwrap(), 3);
        assert_eq!(&buf[..3], b"bye");

        lb.close(client);
        lb.close(server);
        lb.unlisten(9000, 3);
        assert_eq!(lb.stats().active_streams, 0);
        assert_eq!(lb.stats().active_listeners, 0);
    }

    #[test]
    fn keepalive_pool_lifo_reuse_per_origin_cap_and_timeout_eviction() {
        let mut pool = KeepAlivePool::with_timeout(1000);
        let k1 = PoolKey::v4([93, 184, 216, 34], 443, false, 0).with_tls(b"Example.COM");
        let k1_lower = PoolKey::v4([93, 184, 216, 34], 443, false, 0).with_tls(b"example.com");
        assert_eq!(k1, k1_lower);

        // Park MAX_PER_ORIGIN (4) connections for k1.
        for flow in 10..14 {
            assert_eq!(pool.park(flow, k1, 100 + flow as u64), None);
        }
        // Parking a 5th for the same origin evicts the oldest (flow 10).
        assert_eq!(pool.park(14, k1, 200), Some(10));
        assert_eq!(pool.stats().evicted_lru, 1);

        // Acquire returns LIFO (warmest = 14, then 13).
        assert_eq!(pool.acquire(&k1_lower, 250), Some(14));
        assert_eq!(pool.acquire(&k1_lower, 250), Some(13));
        assert_eq!(pool.stats().hits, 2);

        // Advance time past idle timeout -> remaining flows (11, 12) expire.
        assert_eq!(pool.acquire(&k1, 1500), None);
        let mut expired = [0usize; 8];
        let n = pool.evict_expired(1500, &mut expired);
        assert_eq!(n, 2);
        let mut got = expired[..n].to_vec();
        got.sort_unstable();
        assert_eq!(got, vec![11, 12]);
        assert_eq!(pool.stats().evicted_timeout, 2);
        assert_eq!(pool.stats().active, 0);
    }
}
