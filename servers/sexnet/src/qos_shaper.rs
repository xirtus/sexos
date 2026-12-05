// SPDX-License-Identifier: GPL-3.0-only
//! Interactive-first QoS traffic shaper for `sexnet`.
//!
//! `#![no_std]` + `alloc`, integer-only (no floating-point instructions):
//! - [`QosClassifier`]: DSCP / protocol / port / X9 classifier mapping packets
//!   into [`TrafficClass::Realtime`], [`TrafficClass::Interactive`],
//!   [`TrafficClass::Bulk`], or [`TrafficClass::Background`].
//! - [`TokenBucket`]: Integer-only microsecond-precision token bucket rate
//!   limiter with fractional remainder accumulation.
//! - [`CoDelState`]: RFC 8289 Controlled Delay (CoDel) AQM sojourn-time
//!   dropper using exact integer `isqrt` control law so bufferbloat never
//!   accumulates in bulk queues.
//! - [`QosShaper`]: Interactive-first Deficit Round Robin (DRR) + Token Bucket
//!   + CoDel egress scheduler ensuring bulk downloads never starve gaming,
//!   SSH, VoIP, or X9 interactive latency.

extern crate alloc;

use alloc::collections::VecDeque;
use alloc::vec::Vec;

/// Number of traffic classes managed by [`QosShaper`].
pub const NUM_CLASSES: usize = 4;
/// Default CoDel target sojourn delay (5 ms = 5,000 µs, RFC 8289).
pub const DEFAULT_CODEL_TARGET_US: u64 = 5_000;
/// Default CoDel interval (100 ms = 100,000 µs, RFC 8289).
pub const DEFAULT_CODEL_INTERVAL_US: u64 = 100_000;
/// Default MTU below which CoDel will not drop a queued packet.
pub const DEFAULT_MTU_BYTES: usize = 1500;
/// Default per-class queue byte ceiling (256 KiB).
pub const DEFAULT_MAX_QUEUE_BYTES: usize = 256 * 1024;
/// Small TCP control/ACK packet threshold promoted to Interactive when DSCP=0.
pub const SMALL_INTERACTIVE_TCP_LEN: u32 = 128;

/// IP protocol numbers used by [`QosClassifier`].
pub const PROTO_ICMP: u8 = 1;
pub const PROTO_TCP: u8 = 6;
pub const PROTO_UDP: u8 = 17;
pub const PROTO_ICMPV6: u8 = 58;

/// Well-known DSCP values (6-bit DiffServ code points).
pub const DSCP_BE: u8 = 0;
pub const DSCP_LE: u8 = 1;
pub const DSCP_CS1: u8 = 8;
pub const DSCP_AF21: u8 = 18;
pub const DSCP_AF31: u8 = 26;
pub const DSCP_CS4: u8 = 32;
pub const DSCP_AF41: u8 = 34;
pub const DSCP_AF42: u8 = 36;
pub const DSCP_AF43: u8 = 38;
pub const DSCP_CS5: u8 = 40;
pub const DSCP_EF: u8 = 46;
pub const DSCP_CS6: u8 = 48;

/// QoS traffic class ordered from highest to lowest latency sensitivity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum TrafficClass {
    /// VoIP, audio/video RTP, gaming UDP, ICMP, DSCP EF/CS5/CS6.
    Realtime = 0,
    /// SSH, X9 (`SXP9`), DNS/DoH/DoQ, Mosh, small TCP ACKs, DSCP AF4x/CS4/AF31/AF21.
    Interactive = 1,
    /// Standard HTTP/HTTPS downloads, file transfers, default BE.
    Bulk = 2,
    /// Scavenger backups, background sync, DSCP CS1/LE.
    Background = 3,
}

impl TrafficClass {
    #[inline]
    pub const fn index(self) -> usize {
        self as usize
    }

    #[inline]
    pub const fn from_index(idx: usize) -> Self {
        match idx {
            0 => Self::Realtime,
            1 => Self::Interactive,
            2 => Self::Bulk,
            _ => Self::Background,
        }
    }
}

/// Packet metadata inspected by [`QosClassifier`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PacketMeta {
    /// 6-bit DSCP field (`0..=63`).
    pub dscp: u8,
    /// IP protocol number (`1`=ICMP, `6`=TCP, `17`=UDP, `58`=ICMPv6).
    pub protocol: u8,
    pub src_port: u16,
    pub dst_port: u16,
    /// Wire length in bytes.
    pub len: u32,
    /// Explicitly tagged as SexNet X9 (`SXP9`) interactive traffic.
    pub is_x9: bool,
}

/// Custom `(protocol, port) -> TrafficClass` override rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PortRule {
    /// Protocol (`0` matches any protocol).
    pub protocol: u8,
    pub port: u16,
    pub class: TrafficClass,
}

/// DSCP / port / X9 traffic classifier.
#[derive(Clone, Debug, Default)]
pub struct QosClassifier {
    port_rules: Vec<PortRule>,
}

impl QosClassifier {
    pub const fn new() -> Self {
        Self {
            port_rules: Vec::new(),
        }
    }

    pub fn add_port_rule(&mut self, protocol: u8, port: u16, class: TrafficClass) {
        self.port_rules.push(PortRule {
            protocol,
            port,
            class,
        });
    }

    /// Classifies a packet into its [`TrafficClass`].
    pub fn classify(&self, meta: &PacketMeta) -> TrafficClass {
        // 1. Explicit DSCP markings take precedence when non-BE.
        match meta.dscp & 0x3f {
            DSCP_EF | DSCP_CS5 | DSCP_CS6 => return TrafficClass::Realtime,
            DSCP_CS4 | DSCP_AF41 | DSCP_AF42 | DSCP_AF43 | DSCP_AF31 | DSCP_AF21 => {
                return TrafficClass::Interactive;
            }
            DSCP_CS1 | DSCP_LE => return TrafficClass::Background,
            _ => {}
        }

        // 2. X9 (SXP9) traffic is always interactive-first.
        if meta.is_x9 {
            return TrafficClass::Interactive;
        }

        // 3. Explicit custom port overrides.
        for rule in &self.port_rules {
            let proto_match = rule.protocol == 0 || rule.protocol == meta.protocol;
            if proto_match && (rule.port == meta.dst_port || rule.port == meta.src_port) {
                return rule.class;
            }
        }

        // 4. Built-in protocol & well-known port heuristics.
        if meta.protocol == PROTO_ICMP || meta.protocol == PROTO_ICMPV6 {
            return TrafficClass::Realtime;
        }

        let ports = [meta.src_port, meta.dst_port];
        // VoIP / STUN / TURN / SIP / WireGuard control
        if meta.protocol == PROTO_UDP
            && ports
                .iter()
                .any(|&p| matches!(p, 3478..=3479 | 5060..=5061 | 16384..=32767))
        {
            return TrafficClass::Realtime;
        }

        // SSH (22), DNS (53), NTP (123), DoT/DoQ (853), Mosh (60000..=61000)
        if ports
            .iter()
            .any(|&p| matches!(p, 22 | 53 | 123 | 853 | 60000..=61000))
        {
            return TrafficClass::Interactive;
        }

        // Scavenger / bulk-sync ports: FTP-data (20), rsync (873), BitTorrent (6881..=6889)
        if ports
            .iter()
            .any(|&p| matches!(p, 20 | 873 | 6881..=6889))
        {
            return TrafficClass::Background;
        }

        // Small TCP control / ACK packets avoid ACK-clock starvation under download saturation.
        if meta.protocol == PROTO_TCP && meta.len <= SMALL_INTERACTIVE_TCP_LEN {
            return TrafficClass::Interactive;
        }

        TrafficClass::Bulk
    }
}

/// Integer-only microsecond-precision token bucket rate limiter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TokenBucket {
    rate_bytes_per_sec: u64,
    burst_bytes: u64,
    tokens: u64,
    last_refill_us: u64,
    remainder_acc: u64,
}

impl TokenBucket {
    /// Creates a full token bucket at `now_us`.
    /// A `rate_bytes_per_sec` of `0` represents an unlimited (unthrottled) bucket.
    pub const fn new(rate_bytes_per_sec: u64, burst_bytes: u64, now_us: u64) -> Self {
        Self {
            rate_bytes_per_sec,
            burst_bytes,
            tokens: burst_bytes,
            last_refill_us: now_us,
            remainder_acc: 0,
        }
    }

    #[inline]
    pub const fn is_unlimited(&self) -> bool {
        self.rate_bytes_per_sec == 0
    }

    #[inline]
    pub const fn tokens(&self) -> u64 {
        self.tokens
    }

    /// Refills tokens elapsed between `last_refill_us` and `now_us`.
    pub fn refill(&mut self, now_us: u64) {
        if self.is_unlimited() || now_us <= self.last_refill_us {
            return;
        }
        let delta_us = now_us - self.last_refill_us;
        self.last_refill_us = now_us;

        let num = (delta_us as u128)
            .saturating_mul(self.rate_bytes_per_sec as u128)
            .saturating_add(self.remainder_acc as u128);
        let added = (num / 1_000_000) as u64;
        self.remainder_acc = (num % 1_000_000) as u64;
        self.tokens = self.tokens.saturating_add(added).min(self.burst_bytes);
        if self.tokens == self.burst_bytes {
            self.remainder_acc = 0;
        }
    }

    /// Attempts to consume `bytes` tokens at `now_us`. Returns `true` if allowed.
    pub fn try_consume(&mut self, bytes: u64, now_us: u64) -> bool {
        if self.is_unlimited() {
            return true;
        }
        self.refill(now_us);
        if self.tokens >= bytes {
            self.tokens -= bytes;
            true
        } else {
            false
        }
    }

    /// Returns the number of microseconds to wait until `bytes` tokens will be
    /// available (or `0` if already available or unlimited).
    pub fn wait_time_us(&mut self, bytes: u64, now_us: u64) -> u64 {
        if self.is_unlimited() {
            return 0;
        }
        self.refill(now_us);
        if self.tokens >= bytes {
            return 0;
        }
        let deficit = bytes - self.tokens;
        let num = (deficit as u128).saturating_mul(1_000_000);
        let rate = self.rate_bytes_per_sec as u128;
        num.div_ceil(rate) as u64
    }
}

/// Exact integer square root `floor(sqrt(n))` (returns at least 1 for `n >= 1`).
#[inline]
pub const fn isqrt_u32(n: u32) -> u32 {
    if n <= 1 {
        return n;
    }
    let mut x = n;
    let mut y = (x + 1) / 2;
    while y < x {
        x = y;
        y = (x + n / x) / 2;
    }
    x
}

/// RFC 8289 Controlled Delay (CoDel) AQM sojourn-time dropper state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CoDelState {
    pub target_us: u64,
    pub interval_us: u64,
    pub mtu_bytes: usize,
    pub first_above_time_us: u64,
    pub drop_next_us: u64,
    pub count: u32,
    pub last_count: u32,
    pub dropping: bool,
    pub total_drops: u64,
}

impl CoDelState {
    pub const fn new(target_us: u64, interval_us: u64, mtu_bytes: usize) -> Self {
        Self {
            target_us,
            interval_us,
            mtu_bytes,
            first_above_time_us: 0,
            drop_next_us: 0,
            count: 0,
            last_count: 0,
            dropping: false,
            total_drops: 0,
        }
    }

    pub const fn default_rfc8289() -> Self {
        Self::new(
            DEFAULT_CODEL_TARGET_US,
            DEFAULT_CODEL_INTERVAL_US,
            DEFAULT_MTU_BYTES,
        )
    }

    #[inline]
    fn control_law(&self, t_us: u64, count: u32) -> u64 {
        let denom = isqrt_u32(count.max(1)).max(1) as u64;
        t_us.saturating_add(self.interval_us / denom)
    }

    /// Evaluates whether a packet with `sojourn_us` waiting time in a queue of
    /// `queue_bytes` should be dropped at `now_us`.
    ///
    /// Implements the RFC 8289 CoDel state machine:
    /// - Below `target_us` or when `queue_bytes <= mtu_bytes`: never drop,
    ///   reset `first_above_time_us`, and exit dropping state.
    /// - Above `target_us` continuously for `interval_us`: enter dropping state
    ///   and drop packets spaced by `interval_us / isqrt(count)`.
    pub fn should_drop(&mut self, sojourn_us: u64, queue_bytes: usize, now_us: u64) -> bool {
        let ok_to_drop = if sojourn_us < self.target_us || queue_bytes <= self.mtu_bytes {
            self.first_above_time_us = 0;
            false
        } else if self.first_above_time_us == 0 {
            self.first_above_time_us = now_us.saturating_add(self.interval_us);
            false
        } else {
            now_us >= self.first_above_time_us
        };

        if self.dropping {
            if !ok_to_drop {
                self.dropping = false;
                return false;
            }
            if now_us >= self.drop_next_us {
                self.count = self.count.saturating_add(1);
                self.drop_next_us = self.control_law(self.drop_next_us, self.count);
                self.total_drops = self.total_drops.saturating_add(1);
                return true;
            }
            false
        } else if ok_to_drop {
            self.dropping = true;
            let delta = self.count.saturating_sub(self.last_count);
            self.count = if delta > 1
                && now_us.saturating_sub(self.drop_next_us) < self.interval_us.saturating_mul(16)
            {
                delta
            } else {
                1
            };
            self.last_count = self.count;
            self.drop_next_us = self.control_law(now_us, self.count);
            self.total_drops = self.total_drops.saturating_add(1);
            true
        } else {
            false
        }
    }
}

/// Packet buffered inside a [`QosShaper`] class queue.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueuedPacket {
    pub class: TrafficClass,
    pub enqueue_time_us: u64,
    pub wire_len: usize,
    pub payload: Vec<u8>,
}

/// Per-class QoS telemetry counters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ClassStats {
    pub enqueued_packets: u64,
    pub dequeued_packets: u64,
    pub enqueued_bytes: u64,
    pub dequeued_bytes: u64,
    pub tail_drops: u64,
    pub codel_drops: u64,
    pub max_sojourn_us: u64,
    pub last_sojourn_us: u64,
}

/// Queue state for a single [`TrafficClass`].
#[derive(Clone, Debug)]
struct ClassQueue {
    packets: VecDeque<QueuedPacket>,
    queued_bytes: usize,
    max_queue_bytes: usize,
    quantum: u32,
    deficit: i64,
    codel_enabled: bool,
    codel: CoDelState,
    stats: ClassStats,
}

impl ClassQueue {
    fn new(quantum: u32, max_queue_bytes: usize, codel_enabled: bool, codel: CoDelState) -> Self {
        Self {
            packets: VecDeque::new(),
            queued_bytes: 0,
            max_queue_bytes,
            quantum,
            deficit: 0,
            codel_enabled,
            codel,
            stats: ClassStats::default(),
        }
    }

    fn enqueue(&mut self, pkt: QueuedPacket) -> bool {
        if self.queued_bytes.saturating_add(pkt.wire_len) > self.max_queue_bytes {
            self.stats.tail_drops = self.stats.tail_drops.saturating_add(1);
            return false;
        }
        self.queued_bytes += pkt.wire_len;
        self.stats.enqueued_packets = self.stats.enqueued_packets.saturating_add(1);
        self.stats.enqueued_bytes = self.stats.enqueued_bytes.saturating_add(pkt.wire_len as u64);
        self.packets.push_back(pkt);
        true
    }

    /// Pops the head packet after running CoDel sojourn-time dropping if enabled.
    /// Returns `Some(pkt)` if a packet survived AQM, or `None` if queue is now empty.
    fn pop_with_codel(&mut self, now_us: u64) -> Option<QueuedPacket> {
        while let Some(pkt) = self.packets.pop_front() {
            let queue_bytes_before = self.queued_bytes;
            self.queued_bytes = self.queued_bytes.saturating_sub(pkt.wire_len);
            let sojourn_us = now_us.saturating_sub(pkt.enqueue_time_us);
            if self.codel_enabled
                && self.codel.should_drop(sojourn_us, queue_bytes_before, now_us)
            {
                self.stats.codel_drops = self.stats.codel_drops.saturating_add(1);
                continue;
            }
            self.stats.dequeued_packets = self.stats.dequeued_packets.saturating_add(1);
            self.stats.dequeued_bytes =
                self.stats.dequeued_bytes.saturating_add(pkt.wire_len as u64);
            self.stats.last_sojourn_us = sojourn_us;
            if sojourn_us > self.stats.max_sojourn_us {
                self.stats.max_sojourn_us = sojourn_us;
            }
            return Some(pkt);
        }
        self.deficit = 0;
        None
    }
}

/// Interactive-first QoS shaper combining:
/// - DSCP/port/X9 classification ([`QosClassifier`])
/// - Strict-priority interactive-first scheduling for `Realtime` and `Interactive`
/// - Deficit Round Robin (DRR) weighted fair sharing between `Bulk` and `Background`
/// - CoDel AQM sojourn-time dropping on `Bulk` / `Background` queues
/// - Global egress [`TokenBucket`] rate limiter
#[derive(Clone, Debug)]
pub struct QosShaper {
    pub classifier: QosClassifier,
    queues: [ClassQueue; NUM_CLASSES],
    egress_bucket: TokenBucket,
    /// DRR cursor toggling between `Bulk` (2) and `Background` (3).
    drr_cursor: usize,
    /// Consecutive high-priority packets served before checking bulk starvation guard.
    hi_prio_streak: u32,
    /// Maximum consecutive `Realtime`/`Interactive` packets before yielding one DRR
    /// turn to `Bulk`/`Background` (prevents 100% starvation; `0` = strict priority).
    pub hi_prio_burst_limit: u32,
}

impl QosShaper {
    /// Creates an interactive-first QoS shaper with the given egress link rate
    /// (`rate_bytes_per_sec = 0` disables rate limiting) and burst size.
    pub fn new(rate_bytes_per_sec: u64, burst_bytes: u64, now_us: u64) -> Self {
        Self {
            classifier: QosClassifier::new(),
            queues: [
                // Realtime: no CoDel drop on normal traffic, generous quantum
                ClassQueue::new(4500, DEFAULT_MAX_QUEUE_BYTES, false, CoDelState::default_rfc8289()),
                // Interactive: no CoDel drop on normal traffic, high quantum
                ClassQueue::new(3000, DEFAULT_MAX_QUEUE_BYTES, false, CoDelState::default_rfc8289()),
                // Bulk: CoDel enabled (5ms target, 100ms interval), 1500B quantum
                ClassQueue::new(1500, DEFAULT_MAX_QUEUE_BYTES, true, CoDelState::default_rfc8289()),
                // Background: CoDel enabled, 750B quantum (1:2 weight vs Bulk)
                ClassQueue::new(750, DEFAULT_MAX_QUEUE_BYTES, true, CoDelState::default_rfc8289()),
            ],
            egress_bucket: TokenBucket::new(rate_bytes_per_sec, burst_bytes, now_us),
            drr_cursor: TrafficClass::Bulk.index(),
            hi_prio_streak: 0,
            hi_prio_burst_limit: 32,
        }
    }

    /// Configures the CoDel parameters for a specific class queue.
    pub fn set_codel(&mut self, class: TrafficClass, enabled: bool, codel: CoDelState) {
        let q = &mut self.queues[class.index()];
        q.codel_enabled = enabled;
        q.codel = codel;
    }

    /// Configures the DRR quantum (bytes per round) for a specific class queue.
    pub fn set_quantum(&mut self, class: TrafficClass, quantum: u32) {
        self.queues[class.index()].quantum = quantum.max(1);
    }

    /// Classifies and enqueues a packet at `now_us`. Returns `Some(class)` if
    /// enqueued or `None` if tail-dropped due to queue byte limit.
    pub fn enqueue(&mut self, meta: &PacketMeta, payload: Vec<u8>, now_us: u64) -> Option<TrafficClass> {
        let class = self.classifier.classify(meta);
        let wire_len = (meta.len as usize).max(payload.len()).max(1);
        let pkt = QueuedPacket {
            class,
            enqueue_time_us: now_us,
            wire_len,
            payload,
        };
        if self.queues[class.index()].enqueue(pkt) {
            Some(class)
        } else {
            None
        }
    }

    /// Returns total buffered packets across all classes.
    pub fn total_queued_packets(&self) -> usize {
        self.queues.iter().map(|q| q.packets.len()).sum()
    }

    /// Returns buffered packets in one class.
    pub fn class_queued_packets(&self, class: TrafficClass) -> usize {
        self.queues[class.index()].packets.len()
    }

    /// Returns telemetry counters for `class`.
    pub fn stats(&self, class: TrafficClass) -> ClassStats {
        self.queues[class.index()].stats
    }

    /// Returns a reference to the egress token bucket.
    pub fn egress_bucket(&self) -> &TokenBucket {
        &self.egress_bucket
    }

    fn try_dequeue_class(&mut self, class_idx: usize, now_us: u64) -> Option<QueuedPacket> {
        // Peek head length before consuming tokens; if CoDel drops head packets,
        // dropped packets do NOT consume egress link tokens.
        loop {
            let head_len = self.queues[class_idx].packets.front()?.wire_len;
            if self.queues[class_idx].codel_enabled {
                let sojourn = now_us.saturating_sub(
                    self.queues[class_idx].packets.front()?.enqueue_time_us,
                );
                let qbytes = self.queues[class_idx].queued_bytes;
                if self.queues[class_idx].codel.should_drop(sojourn, qbytes, now_us) {
                    if let Some(dropped) = self.queues[class_idx].packets.pop_front() {
                        self.queues[class_idx].queued_bytes =
                            self.queues[class_idx].queued_bytes.saturating_sub(dropped.wire_len);
                        self.queues[class_idx].stats.codel_drops =
                            self.queues[class_idx].stats.codel_drops.saturating_add(1);
                    }
                    continue;
                }
            }
            if !self.egress_bucket.try_consume(head_len as u64, now_us) {
                return None;
            }
            // Bypass CoDel on this pop because we already evaluated CoDel above.
            let pkt = self.queues[class_idx].packets.pop_front()?;
            self.queues[class_idx].queued_bytes =
                self.queues[class_idx].queued_bytes.saturating_sub(pkt.wire_len);
            let sojourn = now_us.saturating_sub(pkt.enqueue_time_us);
            let st = &mut self.queues[class_idx].stats;
            st.dequeued_packets = st.dequeued_packets.saturating_add(1);
            st.dequeued_bytes = st.dequeued_bytes.saturating_add(pkt.wire_len as u64);
            st.last_sojourn_us = sojourn;
            if sojourn > st.max_sojourn_us {
                st.max_sojourn_us = sojourn;
            }
            return Some(pkt);
        }
    }

    fn try_dequeue_drr_lower(&mut self, now_us: u64) -> Option<QueuedPacket> {
        let lower = [TrafficClass::Bulk.index(), TrafficClass::Background.index()];
        if self.queues[lower[0]].packets.is_empty() && self.queues[lower[1]].packets.is_empty() {
            return None;
        }

        // At most a few rounds to accumulate enough deficit for the next packet.
        for _ in 0..8 {
            let idx = self.drr_cursor;
            let next_idx = if idx == lower[0] { lower[1] } else { lower[0] };

            if self.queues[idx].packets.is_empty() {
                self.queues[idx].deficit = 0;
                self.drr_cursor = next_idx;
                continue;
            }

            if self.queues[idx].deficit <= 0 {
                let q = self.queues[idx].quantum as i64;
                self.queues[idx].deficit += q;
            }

            // First, let CoDel purge any stale head packets without spending deficit/tokens.
            while let Some(front) = self.queues[idx].packets.front() {
                if !self.queues[idx].codel_enabled {
                    break;
                }
                let sojourn = now_us.saturating_sub(front.enqueue_time_us);
                let qbytes = self.queues[idx].queued_bytes;
                if self.queues[idx].codel.should_drop(sojourn, qbytes, now_us) {
                    if let Some(dropped) = self.queues[idx].packets.pop_front() {
                        self.queues[idx].queued_bytes =
                            self.queues[idx].queued_bytes.saturating_sub(dropped.wire_len);
                        self.queues[idx].stats.codel_drops =
                            self.queues[idx].stats.codel_drops.saturating_add(1);
                    }
                } else {
                    break;
                }
            }

            let Some(head_len) = self.queues[idx].packets.front().map(|p| p.wire_len) else {
                self.queues[idx].deficit = 0;
                self.drr_cursor = next_idx;
                continue;
            };

            if self.queues[idx].deficit >= head_len as i64 {
                if !self.egress_bucket.try_consume(head_len as u64, now_us) {
                    return None;
                }
                self.queues[idx].deficit -= head_len as i64;
                let pkt = self.queues[idx].packets.pop_front()?;
                self.queues[idx].queued_bytes =
                    self.queues[idx].queued_bytes.saturating_sub(pkt.wire_len);
                let sojourn = now_us.saturating_sub(pkt.enqueue_time_us);
                let st = &mut self.queues[idx].stats;
                st.dequeued_packets = st.dequeued_packets.saturating_add(1);
                st.dequeued_bytes = st.dequeued_bytes.saturating_add(pkt.wire_len as u64);
                st.last_sojourn_us = sojourn;
                if sojourn > st.max_sojourn_us {
                    st.max_sojourn_us = sojourn;
                }
                if self.queues[idx].deficit <= 0 || self.queues[idx].packets.is_empty() {
                    if self.queues[idx].packets.is_empty() {
                        self.queues[idx].deficit = 0;
                    }
                    self.drr_cursor = next_idx;
                }
                return Some(pkt);
            } else {
                // Not enough deficit yet; add one round's quantum for the next visit and rotate.
                let q = self.queues[idx].quantum as i64;
                self.queues[idx].deficit += q;
                self.drr_cursor = next_idx;
            }
        }
        None
    }

    /// Dequeues the next packet to transmit at `now_us` according to
    /// interactive-first priority + DRR + CoDel + egress TokenBucket pacing.
    pub fn dequeue(&mut self, now_us: u64) -> Option<QueuedPacket> {
        let lower_has_work = !self.queues[TrafficClass::Bulk.index()].packets.is_empty()
            || !self.queues[TrafficClass::Background.index()].packets.is_empty();

        // Anti-starvation guard: if high-priority burst limit was hit and lower
        // queues have work, serve one DRR packet from Bulk/Background.
        if self.hi_prio_burst_limit > 0
            && self.hi_prio_streak >= self.hi_prio_burst_limit
            && lower_has_work
        {
            if let Some(pkt) = self.try_dequeue_drr_lower(now_us) {
                self.hi_prio_streak = 0;
                return Some(pkt);
            }
        }

        // Interactive-first: Realtime -> Interactive strictly ahead of Bulk/Background.
        for hi_idx in [TrafficClass::Realtime.index(), TrafficClass::Interactive.index()] {
            if !self.queues[hi_idx].packets.is_empty() {
                let pkt = self.try_dequeue_class(hi_idx, now_us);
                if pkt.is_some() {
                    self.hi_prio_streak = self.hi_prio_streak.saturating_add(1);
                    return pkt;
                }
                // Rate-limited right now; do not bypass interactive with bulk.
                return None;
            }
        }

        self.hi_prio_streak = 0;
        self.try_dequeue_drr_lower(now_us)
    }

    /// Directly runs CoDel purge on a queue if called in maintenance ticks.
    pub fn drain_class_with_codel(&mut self, class: TrafficClass, now_us: u64) -> Option<QueuedPacket> {
        self.queues[class.index()].pop_with_codel(now_us)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(dscp: u8, proto: u8, src: u16, dst: u16, len: u32, is_x9: bool) -> PacketMeta {
        PacketMeta {
            dscp,
            protocol: proto,
            src_port: src,
            dst_port: dst,
            len,
            is_x9,
        }
    }

    #[test]
    fn classifier_dscp_ports_and_x9() {
        let mut cls = QosClassifier::new();
        assert_eq!(cls.classify(&meta(DSCP_EF, PROTO_UDP, 5000, 5000, 200, false)), TrafficClass::Realtime);
        assert_eq!(cls.classify(&meta(DSCP_CS1, PROTO_TCP, 443, 55000, 1400, false)), TrafficClass::Background);
        assert_eq!(cls.classify(&meta(DSCP_BE, PROTO_TCP, 50000, 22, 100, false)), TrafficClass::Interactive);
        assert_eq!(cls.classify(&meta(DSCP_BE, PROTO_UDP, 50000, 853, 80, false)), TrafficClass::Interactive);
        assert_eq!(cls.classify(&meta(DSCP_BE, PROTO_TCP, 50000, 443, 1400, true)), TrafficClass::Interactive);
        assert_eq!(cls.classify(&meta(DSCP_BE, PROTO_TCP, 50000, 443, 1400, false)), TrafficClass::Bulk);
        assert_eq!(cls.classify(&meta(DSCP_BE, PROTO_TCP, 50000, 443, 64, false)), TrafficClass::Interactive);
        assert_eq!(cls.classify(&meta(DSCP_BE, PROTO_ICMP, 0, 0, 64, false)), TrafficClass::Realtime);

        // Custom game UDP port rule
        cls.add_port_rule(PROTO_UDP, 27015, TrafficClass::Realtime);
        assert_eq!(cls.classify(&meta(DSCP_BE, PROTO_UDP, 55555, 27015, 250, false)), TrafficClass::Realtime);
    }

    #[test]
    fn token_bucket_exact_pacing() {
        // 1,000,000 bytes/s = 1 byte/us, burst 1500 bytes
        let mut tb = TokenBucket::new(1_000_000, 1500, 0);
        assert!(tb.try_consume(1500, 0));
        assert!(!tb.try_consume(1, 0));
        assert_eq!(tb.wait_time_us(500, 0), 500);
        assert!(!tb.try_consume(500, 499));
        assert!(tb.try_consume(500, 500));
        // Burst cap holds after long idle
        tb.refill(10_000_000);
        assert_eq!(tb.tokens(), 1500);
    }

    #[test]
    fn codel_sojourn_time_drop_and_recovery() {
        let mut codel = CoDelState::default_rfc8289();
        // Below target (4ms < 5ms): never drop
        assert!(!codel.should_drop(4_000, 10_000, 10_000));
        assert!(!codel.dropping);

        // Above target (20ms >= 5ms): first observation sets first_above_time = now + 100ms
        assert!(!codel.should_drop(20_000, 10_000, 20_000));
        assert!(!codel.dropping);
        assert_eq!(codel.first_above_time_us, 120_000);

        // Still before interval elapses: no drop
        assert!(!codel.should_drop(20_000, 10_000, 119_999));
        assert!(!codel.dropping);

        // At interval boundary (120_000): enters dropping state and drops 1st packet
        assert!(codel.should_drop(20_000, 10_000, 120_000));
        assert!(codel.dropping);
        assert_eq!(codel.total_drops, 1);
        let next_drop = codel.drop_next_us;
        assert_eq!(next_drop, 220_000);

        // Before next_drop: does not drop
        assert!(!codel.should_drop(20_000, 10_000, 219_000));
        // At next_drop: drops again with shorter interval (100_000 / isqrt(2))
        assert!(codel.should_drop(20_000, 10_000, 220_000));
        assert_eq!(codel.total_drops, 2);

        // Once sojourn falls below target, CoDel exits dropping state cleanly
        assert!(!codel.should_drop(2_000, 10_000, 230_000));
        assert!(!codel.dropping);
    }

    #[test]
    fn interactive_latency_isolated_under_bulk_saturation() {
        // 10 MB/s link, 15 KB burst
        let mut shaper = QosShaper::new(10_000_000, 15_000, 0);

        // Saturate Bulk queue with 40 full-MTU (1500B) packets at t = 0
        let bulk_meta = meta(DSCP_BE, PROTO_TCP, 50000, 443, 1500, false);
        for i in 0..40u8 {
            assert_eq!(
                shaper.enqueue(&bulk_meta, alloc::vec![i; 1500], 0),
                Some(TrafficClass::Bulk)
            );
        }

        // Enqueue an SSH interactive packet and a VoIP realtime packet at t = 500 us
        let ssh_meta = meta(DSCP_BE, PROTO_TCP, 50001, 22, 120, false);
        let voip_meta = meta(DSCP_EF, PROTO_UDP, 5060, 5060, 160, false);
        assert_eq!(
            shaper.enqueue(&ssh_meta, alloc::vec![0xAA; 120], 500),
            Some(TrafficClass::Interactive)
        );
        assert_eq!(
            shaper.enqueue(&voip_meta, alloc::vec![0xBB; 160], 500),
            Some(TrafficClass::Realtime)
        );

        // Immediate dequeue at t = 550 us MUST serve Realtime first, then Interactive,
        // both with 50 us sojourn latency, BEFORE any of the 40 queued Bulk packets!
        let p1 = shaper.dequeue(550).unwrap();
        assert_eq!(p1.class, TrafficClass::Realtime);
        assert_eq!(shaper.stats(TrafficClass::Realtime).last_sojourn_us, 50);

        let p2 = shaper.dequeue(550).unwrap();
        assert_eq!(p2.class, TrafficClass::Interactive);
        assert_eq!(shaper.stats(TrafficClass::Interactive).last_sojourn_us, 50);

        let p3 = shaper.dequeue(550).unwrap();
        assert_eq!(p3.class, TrafficClass::Bulk);

        // Advance time by 200 ms so remaining Bulk packets have 200ms sojourn -> CoDel drops!
        let _ = shaper.dequeue(10_000); // triggers first_above_time = 110_000
        let _ = shaper.dequeue(120_000); // triggers CoDel drop
        assert!(shaper.stats(TrafficClass::Bulk).codel_drops >= 1);
    }

    #[test]
    fn drr_weighted_fair_sharing_bulk_vs_background() {
        // Unlimited link rate, CoDel disabled so we test pure DRR byte weights (1500 vs 750 = 2:1)
        let mut shaper = QosShaper::new(0, 0, 0);
        shaper.set_codel(TrafficClass::Bulk, false, CoDelState::default_rfc8289());
        shaper.set_codel(TrafficClass::Background, false, CoDelState::default_rfc8289());

        let bulk_meta = meta(DSCP_BE, PROTO_TCP, 50000, 443, 750, false);
        let bg_meta = meta(DSCP_CS1, PROTO_TCP, 50001, 443, 750, false);

        for _ in 0..30 {
            shaper.enqueue(&bulk_meta, alloc::vec![1; 750], 0);
            shaper.enqueue(&bg_meta, alloc::vec![2; 750], 0);
        }

        let mut bulk_served = 0usize;
        let mut bg_served = 0usize;
        for _ in 0..30 {
            let pkt = shaper.dequeue(100).unwrap();
            match pkt.class {
                TrafficClass::Bulk => bulk_served += 1,
                TrafficClass::Background => bg_served += 1,
                _ => panic!("unexpected class"),
            }
        }
        // With 1500B quantum for Bulk and 750B quantum for Background, 30 packets -> 20 Bulk : 10 Background
        assert_eq!(bulk_served, 20);
        assert_eq!(bg_served, 10);
    }
}
