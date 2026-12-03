// SPDX-License-Identifier: GPL-3.0-only
//! WireGuard fast-path data plane for `sexnet`.
//!
//! `#![no_std]` + `alloc`, integer-only (no floating-point instructions):
//! - [`WgPeerTable`]: Peer table with AllowedIPs longest-prefix-match (LPM)
//!   cryptokey routing (IPv4 `/0..=/32` and IPv6 `/0..=/128`) plus reverse-path
//!   source IP verification and endpoint roaming updates.
//! - [`ReplayWindow`]: RFC 6479 256-bit sliding replay-window anti-replay
//!   filter (`[u64; 4]`) handling out-of-order packets, duplicates, window
//!   jumps (`>= 256`), and counter exhaustion (`REJECT_AFTER_MESSAGES`).
//! - [`SessionKeyState`]: WireGuard `current` / `previous` / `next` keypair
//!   rotation state machine with responder key confirmation promotion and
//!   expiry zeroization.
//! - [`PeerTimers`]: Keepalive (passive + persistent) and rekey timer state
//!   machine following WireGuard timing constants.
//! - [`TransportHeader`]: WireGuard Type-4 transport data header encoder and
//!   decoder (`[4, 0, 0, 0] || receiver_index_le32 || counter_le64`).

extern crate alloc;

use alloc::vec::Vec;

/// WireGuard Type-4 transport data message type byte.
pub const WG_MSG_TYPE_TRANSPORT: u8 = 4;
/// WireGuard Type-4 transport header length in bytes (1 + 3 + 4 + 8).
pub const WG_TRANSPORT_HEADER_LEN: usize = 16;
/// Poly1305 AEAD authentication tag length in bytes.
pub const WG_AEAD_TAG_LEN: usize = 16;
/// Minimum valid Type-4 transport packet length (header + 16-byte AEAD tag for empty keepalive).
pub const WG_MIN_TRANSPORT_PACKET_LEN: usize = WG_TRANSPORT_HEADER_LEN + WG_AEAD_TAG_LEN;
/// WireGuard symmetric / public key length in bytes.
pub const WG_KEY_LEN: usize = 32;
/// RFC 6479 sliding replay window size in bits (`4 * 64 = 256`).
pub const WG_REPLAY_WINDOW_BITS: u64 = 256;

/// WireGuard spec `REKEY_AFTER_MESSAGES` (`2^60`).
pub const REKEY_AFTER_MESSAGES: u64 = 1u64 << 60;
/// WireGuard spec `REJECT_AFTER_MESSAGES` (`2^64 - 2^13 - 1`).
pub const REJECT_AFTER_MESSAGES: u64 = u64::MAX - (1u64 << 13);
/// WireGuard spec `REKEY_AFTER_TIME` (120 seconds in milliseconds).
pub const REKEY_AFTER_TIME_MS: u64 = 120_000;
/// WireGuard spec `REJECT_AFTER_TIME` (180 seconds in milliseconds).
pub const REJECT_AFTER_TIME_MS: u64 = 180_000;
/// WireGuard spec `KEEPALIVE_TIMEOUT` (10 seconds in milliseconds).
pub const KEEPALIVE_TIMEOUT_MS: u64 = 10_000;
/// WireGuard spec `REKEY_TIMEOUT` (5 seconds in milliseconds).
pub const REKEY_TIMEOUT_MS: u64 = 5_000;
/// Maximum number of peers in a [`WgPeerTable`].
pub const MAX_WG_PEERS: usize = 64;
/// Maximum number of AllowedIPs prefixes per peer.
pub const MAX_ALLOWED_IPS_PER_PEER: usize = 64;

/// Errors returned by the WireGuard fast-path data plane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WgError {
    BufferTooShort,
    InvalidMessageType(u8),
    NonZeroReserved([u8; 3]),
    PacketTooShort,
    UnknownReceiverIndex(u32),
    NoRoute,
    NoActiveSession,
    SessionExpired,
    CounterExhausted,
    ReplayDuplicate,
    ReplayTooOld,
    PeerTableFull,
    DuplicatePeerId(u32),
    PeerNotFound(u32),
    AllowedIpsFull,
    InvalidPrefixLen(u8),
    SourceIpNotAllowed,
}

/// IPv4 or IPv6 address for WireGuard cryptokey routing and endpoints.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WgIpAddr {
    V4([u8; 4]),
    V6([u8; 16]),
}

impl WgIpAddr {
    #[inline]
    pub const fn v4(a: u8, b: u8, c: u8, d: u8) -> Self {
        Self::V4([a, b, c, d])
    }

    #[inline]
    pub const fn v6(octets: [u8; 16]) -> Self {
        Self::V6(octets)
    }

    #[inline]
    pub const fn max_prefix_len(self) -> u8 {
        match self {
            Self::V4(_) => 32,
            Self::V6(_) => 128,
        }
    }
}

/// UDP endpoint (`addr:port`) of a WireGuard peer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WgEndpoint {
    pub addr: WgIpAddr,
    pub port: u16,
}

/// CIDR prefix entry in a peer's `AllowedIPs` list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AllowedIp {
    pub network: WgIpAddr,
    pub prefix_len: u8,
}

impl AllowedIp {
    /// Creates a validated CIDR prefix, masking off host bits beyond `prefix_len`.
    pub fn new(network: WgIpAddr, prefix_len: u8) -> Result<Self, WgError> {
        let max_len = network.max_prefix_len();
        if prefix_len > max_len {
            return Err(WgError::InvalidPrefixLen(prefix_len));
        }
        let masked = match network {
            WgIpAddr::V4(bytes) => {
                let raw = u32::from_be_bytes(bytes);
                let mask = if prefix_len == 0 {
                    0u32
                } else {
                    !0u32 << (32 - prefix_len)
                };
                WgIpAddr::V4((raw & mask).to_be_bytes())
            }
            WgIpAddr::V6(bytes) => {
                let raw = u128::from_be_bytes(bytes);
                let mask = if prefix_len == 0 {
                    0u128
                } else {
                    !0u128 << (128 - prefix_len)
                };
                WgIpAddr::V6((raw & mask).to_be_bytes())
            }
        };
        Ok(Self {
            network: masked,
            prefix_len,
        })
    }

    /// Returns `true` if `ip` is of the same address family and matches this CIDR prefix.
    pub fn matches(&self, ip: WgIpAddr) -> bool {
        match (self.network, ip) {
            (WgIpAddr::V4(net), WgIpAddr::V4(candidate)) => {
                if self.prefix_len == 0 {
                    return true;
                }
                let mask = !0u32 << (32 - self.prefix_len);
                (u32::from_be_bytes(net) & mask) == (u32::from_be_bytes(candidate) & mask)
            }
            (WgIpAddr::V6(net), WgIpAddr::V6(candidate)) => {
                if self.prefix_len == 0 {
                    return true;
                }
                let mask = !0u128 << (128 - self.prefix_len);
                (u128::from_be_bytes(net) & mask) == (u128::from_be_bytes(candidate) & mask)
            }
            _ => false,
        }
    }
}

/// Decision returned by [`ReplayWindow`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReplayDecision {
    /// Counter is fresh and has been recorded (when mutating).
    Accept,
    /// Counter was already seen within the active 256-bit window.
    Duplicate,
    /// Counter lags behind `highest` by `>= 256`.
    TooOld,
    /// Counter reached or exceeded `REJECT_AFTER_MESSAGES`.
    CounterExhausted,
}

/// RFC 6479 256-bit sliding replay window (`[u64; 4]`).
///
/// Bit `k` (`0 <= k < 256`) represents counter `highest - k`, stored at
/// `bitmap[k / 64] & (1 << (k % 64))`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReplayWindow {
    bitmap: [u64; 4],
    highest: u64,
    initialized: bool,
}

impl ReplayWindow {
    /// Creates an empty, uninitialized replay window.
    pub const fn new() -> Self {
        Self {
            bitmap: [0u64; 4],
            highest: 0,
            initialized: false,
        }
    }

    /// Resets the replay window to its empty state.
    pub fn reset(&mut self) {
        self.bitmap = [0u64; 4];
        self.highest = 0;
        self.initialized = false;
    }

    /// Returns the highest accepted counter so far, if any packet has been accepted.
    #[inline]
    pub const fn highest(&self) -> Option<u64> {
        if self.initialized {
            Some(self.highest)
        } else {
            None
        }
    }

    /// Non-mutating check of whether `counter` would be accepted.
    pub fn check(&self, counter: u64) -> ReplayDecision {
        if counter >= REJECT_AFTER_MESSAGES {
            return ReplayDecision::CounterExhausted;
        }
        if !self.initialized {
            return ReplayDecision::Accept;
        }
        if counter > self.highest {
            return ReplayDecision::Accept;
        }
        let delta = self.highest - counter;
        if delta >= WG_REPLAY_WINDOW_BITS {
            return ReplayDecision::TooOld;
        }
        let word = (delta / 64) as usize;
        let bit = (delta % 64) as u32;
        if (self.bitmap[word] & (1u64 << bit)) != 0 {
            ReplayDecision::Duplicate
        } else {
            ReplayDecision::Accept
        }
    }

    /// Checks `counter` against the 256-bit sliding window and updates the window
    /// if accepted.
    pub fn check_and_update(&mut self, counter: u64) -> ReplayDecision {
        if counter >= REJECT_AFTER_MESSAGES {
            return ReplayDecision::CounterExhausted;
        }
        if !self.initialized {
            self.initialized = true;
            self.highest = counter;
            self.bitmap = [1u64, 0, 0, 0];
            return ReplayDecision::Accept;
        }
        if counter > self.highest {
            let shift = counter - self.highest;
            if shift >= WG_REPLAY_WINDOW_BITS {
                self.bitmap = [1u64, 0, 0, 0];
            } else {
                let word_shift = (shift / 64) as usize;
                let bit_shift = (shift % 64) as u32;
                let mut next = [0u64; 4];
                for w in (word_shift..4).rev() {
                    let src = w - word_shift;
                    if bit_shift == 0 {
                        next[w] = self.bitmap[src];
                    } else {
                        let hi = self.bitmap[src] << bit_shift;
                        let lo = if src > 0 {
                            self.bitmap[src - 1] >> (64 - bit_shift)
                        } else {
                            0
                        };
                        next[w] = hi | lo;
                    }
                }
                next[0] |= 1u64;
                self.bitmap = next;
            }
            self.highest = counter;
            return ReplayDecision::Accept;
        }

        let delta = self.highest - counter;
        if delta >= WG_REPLAY_WINDOW_BITS {
            return ReplayDecision::TooOld;
        }
        let word = (delta / 64) as usize;
        let bit = (delta % 64) as u32;
        let mask = 1u64 << bit;
        if (self.bitmap[word] & mask) != 0 {
            return ReplayDecision::Duplicate;
        }
        self.bitmap[word] |= mask;
        ReplayDecision::Accept
    }
}

impl Default for ReplayWindow {
    fn default() -> Self {
        Self::new()
    }
}

/// WireGuard Type-4 transport data header (16 bytes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TransportHeader {
    pub receiver_index: u32,
    pub counter: u64,
}

impl TransportHeader {
    /// Encodes the 16-byte WireGuard Type-4 header into `out`.
    pub fn encode(&self, out: &mut [u8]) -> Result<usize, WgError> {
        if out.len() < WG_TRANSPORT_HEADER_LEN {
            return Err(WgError::BufferTooShort);
        }
        out[0] = WG_MSG_TYPE_TRANSPORT;
        out[1] = 0;
        out[2] = 0;
        out[3] = 0;
        out[4..8].copy_from_slice(&self.receiver_index.to_le_bytes());
        out[8..16].copy_from_slice(&self.counter.to_le_bytes());
        Ok(WG_TRANSPORT_HEADER_LEN)
    }

    /// Decodes and validates a 16-byte WireGuard Type-4 header from `buf`.
    pub fn decode(buf: &[u8]) -> Result<Self, WgError> {
        if buf.len() < WG_TRANSPORT_HEADER_LEN {
            return Err(WgError::BufferTooShort);
        }
        if buf[0] != WG_MSG_TYPE_TRANSPORT {
            return Err(WgError::InvalidMessageType(buf[0]));
        }
        if buf[1] != 0 || buf[2] != 0 || buf[3] != 0 {
            return Err(WgError::NonZeroReserved([buf[1], buf[2], buf[3]]));
        }
        let receiver_index = u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]);
        let counter = u64::from_le_bytes([
            buf[8], buf[9], buf[10], buf[11], buf[12], buf[13], buf[14], buf[15],
        ]);
        Ok(Self {
            receiver_index,
            counter,
        })
    }

    /// Encodes a full Type-4 transport packet (`header || ciphertext_and_tag`).
    pub fn encode_packet(&self, ciphertext_and_tag: &[u8]) -> Result<Vec<u8>, WgError> {
        if ciphertext_and_tag.len() < WG_AEAD_TAG_LEN {
            return Err(WgError::PacketTooShort);
        }
        let mut out = Vec::with_capacity(WG_TRANSPORT_HEADER_LEN + ciphertext_and_tag.len());
        let mut hdr = [0u8; WG_TRANSPORT_HEADER_LEN];
        self.encode(&mut hdr)?;
        out.extend_from_slice(&hdr);
        out.extend_from_slice(ciphertext_and_tag);
        Ok(out)
    }

    /// Decodes a full Type-4 transport packet into `(header, ciphertext_and_tag)`.
    pub fn decode_packet(pkt: &[u8]) -> Result<(Self, &[u8]), WgError> {
        if pkt.len() < WG_MIN_TRANSPORT_PACKET_LEN {
            return Err(WgError::PacketTooShort);
        }
        let hdr = Self::decode(&pkt[..WG_TRANSPORT_HEADER_LEN])?;
        Ok((hdr, &pkt[WG_TRANSPORT_HEADER_LEN..]))
    }
}

/// Which keypair slot matched an inbound transport packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeySlot {
    Current,
    Previous,
    Next,
}

/// Symmetric session keypair for one WireGuard handshake epoch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionKeypair {
    pub local_index: u32,
    pub remote_index: u32,
    pub send_key: [u8; WG_KEY_LEN],
    pub recv_key: [u8; WG_KEY_LEN],
    pub send_nonce: u64,
    pub replay: ReplayWindow,
    pub created_at_ms: u64,
    pub is_initiator: bool,
    pub confirmed: bool,
}

impl SessionKeypair {
    /// Creates a new session keypair anchored at `created_at_ms`.
    pub const fn new(
        local_index: u32,
        remote_index: u32,
        send_key: [u8; WG_KEY_LEN],
        recv_key: [u8; WG_KEY_LEN],
        created_at_ms: u64,
        is_initiator: bool,
    ) -> Self {
        Self {
            local_index,
            remote_index,
            send_key,
            recv_key,
            send_nonce: 0,
            replay: ReplayWindow::new(),
            created_at_ms,
            is_initiator,
            confirmed: is_initiator,
        }
    }

    /// Returns `true` if this keypair has exceeded `REJECT_AFTER_TIME_MS` or
    /// `REJECT_AFTER_MESSAGES`.
    #[inline]
    pub fn is_expired(&self, now_ms: u64) -> bool {
        now_ms.saturating_sub(self.created_at_ms) >= REJECT_AFTER_TIME_MS
            || self.send_nonce >= REJECT_AFTER_MESSAGES
    }

    /// Returns `true` if WireGuard should initiate a rekey for this keypair.
    #[inline]
    pub fn needs_rekey(&self, now_ms: u64) -> bool {
        let age = now_ms.saturating_sub(self.created_at_ms);
        if self.send_nonce >= REKEY_AFTER_MESSAGES {
            return true;
        }
        if self.is_initiator {
            age >= REKEY_AFTER_TIME_MS
        } else {
            age >= REJECT_AFTER_TIME_MS.saturating_sub(KEEPALIVE_TIMEOUT_MS + REKEY_TIMEOUT_MS)
        }
    }

    /// Allocates the next outbound send nonce, enforcing expiry and counter limits.
    pub fn next_send_nonce(&mut self, now_ms: u64) -> Result<u64, WgError> {
        if now_ms.saturating_sub(self.created_at_ms) >= REJECT_AFTER_TIME_MS {
            return Err(WgError::SessionExpired);
        }
        if self.send_nonce >= REJECT_AFTER_MESSAGES {
            return Err(WgError::CounterExhausted);
        }
        let n = self.send_nonce;
        self.send_nonce = self.send_nonce.wrapping_add(1);
        Ok(n)
    }

    /// Zeroizes key material using volatile writes so the compiler cannot elide it.
    pub fn zeroize(&mut self) {
        for b in self.send_key.iter_mut() {
            unsafe { core::ptr::write_volatile(b, 0) };
        }
        for b in self.recv_key.iter_mut() {
            unsafe { core::ptr::write_volatile(b, 0) };
        }
        self.replay.reset();
    }
}

/// WireGuard 3-slot session key rotation state (`current`, `previous`, `next`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionKeyState {
    pub current: Option<SessionKeypair>,
    pub previous: Option<SessionKeypair>,
    pub next: Option<SessionKeypair>,
}

impl SessionKeyState {
    pub const fn new() -> Self {
        Self {
            current: None,
            previous: None,
            next: None,
        }
    }

    /// Installs a newly completed initiator keypair as `current`, rotating
    /// the old `current` into `previous` and clearing any unconfirmed `next`.
    pub fn install_initiator(&mut self, mut kp: SessionKeypair) {
        kp.is_initiator = true;
        kp.confirmed = true;
        if let Some(mut old_prev) = self.previous.take() {
            old_prev.zeroize();
        }
        if let Some(mut old_next) = self.next.take() {
            old_next.zeroize();
        }
        self.previous = self.current.take();
        self.current = Some(kp);
    }

    /// Installs a responder keypair into `next` until the initiator sends an
    /// authenticated transport packet referencing `next.local_index`.
    pub fn install_responder_next(&mut self, mut kp: SessionKeypair) {
        kp.is_initiator = false;
        kp.confirmed = false;
        if let Some(mut old_next) = self.next.take() {
            old_next.zeroize();
        }
        self.next = Some(kp);
    }

    /// Promotes `next` -> `current` (rotating old `current` -> `previous`) once
    /// the first authenticated packet arrives for `next`.
    pub fn promote_next(&mut self) -> bool {
        if let Some(mut next_kp) = self.next.take() {
            next_kp.confirmed = true;
            if let Some(mut old_prev) = self.previous.take() {
                old_prev.zeroize();
            }
            self.previous = self.current.take();
            self.current = Some(next_kp);
            true
        } else {
            false
        }
    }

    /// Looks up a mutable keypair slot by `receiver_index` (`local_index`).
    pub fn lookup_rx_mut(&mut self, receiver_index: u32) -> Option<(KeySlot, &mut SessionKeypair)> {
        if let Some(ref mut kp) = self.current {
            if kp.local_index == receiver_index {
                return Some((KeySlot::Current, kp));
            }
        }
        if let Some(ref mut kp) = self.next {
            if kp.local_index == receiver_index {
                return Some((KeySlot::Next, kp));
            }
        }
        if let Some(ref mut kp) = self.previous {
            if kp.local_index == receiver_index {
                return Some((KeySlot::Previous, kp));
            }
        }
        None
    }

    /// Drops and zeroizes any expired keypairs. Returns the count expired.
    pub fn expire_stale(&mut self, now_ms: u64) -> usize {
        let mut count = 0;
        if self.current.as_ref().is_some_and(|k| k.is_expired(now_ms)) {
            if let Some(mut k) = self.current.take() {
                k.zeroize();
            }
            count += 1;
        }
        if self.previous.as_ref().is_some_and(|k| k.is_expired(now_ms)) {
            if let Some(mut k) = self.previous.take() {
                k.zeroize();
            }
            count += 1;
        }
        if self.next.as_ref().is_some_and(|k| k.is_expired(now_ms)) {
            if let Some(mut k) = self.next.take() {
                k.zeroize();
            }
            count += 1;
        }
        count
    }

    /// Returns `true` if `current` needs rekeying or if no `current` keypair exists.
    pub fn needs_rekey(&self, now_ms: u64) -> bool {
        match &self.current {
            Some(kp) => kp.needs_rekey(now_ms),
            None => true,
        }
    }

    /// Returns `true` if any installed keypair is expired.
    pub fn has_expired(&self, now_ms: u64) -> bool {
        self.current.as_ref().is_some_and(|k| k.is_expired(now_ms))
            || self.previous.as_ref().is_some_and(|k| k.is_expired(now_ms))
            || self.next.as_ref().is_some_and(|k| k.is_expired(now_ms))
    }
}

/// Timer actions requested by [`PeerTimers::poll`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TimerActions {
    pub send_keepalive: bool,
    pub initiate_rekey: bool,
    pub drop_expired_keys: bool,
}

/// Keepalive and rekey timer state for one WireGuard peer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PeerTimers {
    pub last_tx_ms: u64,
    pub last_rx_ms: u64,
    pub last_rekey_attempt_ms: u64,
    /// Persistent keepalive interval in milliseconds (`0` = disabled).
    pub persistent_keepalive_ms: u32,
    /// Set when an authenticated data packet was received and we have not yet
    /// replied, triggering a passive keepalive after `KEEPALIVE_TIMEOUT_MS`.
    pub need_passive_keepalive: bool,
}

impl PeerTimers {
    pub const fn new(persistent_keepalive_ms: u32) -> Self {
        Self {
            last_tx_ms: 0,
            last_rx_ms: 0,
            last_rekey_attempt_ms: 0,
            persistent_keepalive_ms,
            need_passive_keepalive: false,
        }
    }

    #[inline]
    pub fn on_tx(&mut self, now_ms: u64) {
        self.last_tx_ms = now_ms;
        self.need_passive_keepalive = false;
    }

    #[inline]
    pub fn on_rx(&mut self, now_ms: u64, is_keepalive_only: bool) {
        self.last_rx_ms = now_ms;
        if !is_keepalive_only {
            self.need_passive_keepalive = true;
        }
    }

    #[inline]
    pub fn on_rekey_attempt(&mut self, now_ms: u64) {
        self.last_rekey_attempt_ms = now_ms;
    }

    /// Evaluates keepalive, rekey, and expiry actions at `now_ms`.
    pub fn poll(&self, now_ms: u64, keys: &SessionKeyState) -> TimerActions {
        let drop_expired_keys = keys.has_expired(now_ms);
        let has_session = keys.current.is_some();

        let passive_due = has_session
            && self.need_passive_keepalive
            && now_ms.saturating_sub(self.last_rx_ms) >= KEEPALIVE_TIMEOUT_MS;

        let persistent_due = has_session
            && self.persistent_keepalive_ms > 0
            && now_ms.saturating_sub(self.last_tx_ms) >= self.persistent_keepalive_ms as u64;

        let rekey_due = keys.needs_rekey(now_ms)
            && (self.last_rekey_attempt_ms == 0
                || now_ms.saturating_sub(self.last_rekey_attempt_ms) >= REKEY_TIMEOUT_MS);

        TimerActions {
            send_keepalive: passive_due || persistent_due,
            initiate_rekey: rekey_due,
            drop_expired_keys,
        }
    }
}

/// WireGuard peer entry in [`WgPeerTable`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WgPeer {
    pub peer_id: u32,
    pub public_key: [u8; WG_KEY_LEN],
    pub endpoint: Option<WgEndpoint>,
    pub allowed_ips: Vec<AllowedIp>,
    pub keys: SessionKeyState,
    pub timers: PeerTimers,
    pub tx_packets: u64,
    pub rx_packets: u64,
    pub tx_bytes: u64,
    pub rx_bytes: u64,
    pub replay_drops: u64,
}

impl WgPeer {
    pub fn new(
        peer_id: u32,
        public_key: [u8; WG_KEY_LEN],
        endpoint: Option<WgEndpoint>,
        persistent_keepalive_ms: u32,
    ) -> Self {
        Self {
            peer_id,
            public_key,
            endpoint,
            allowed_ips: Vec::new(),
            keys: SessionKeyState::new(),
            timers: PeerTimers::new(persistent_keepalive_ms),
            tx_packets: 0,
            rx_packets: 0,
            tx_bytes: 0,
            rx_bytes: 0,
            replay_drops: 0,
        }
    }

    pub fn add_allowed_ip(&mut self, prefix: AllowedIp) -> Result<(), WgError> {
        if self.allowed_ips.len() >= MAX_ALLOWED_IPS_PER_PEER {
            return Err(WgError::AllowedIpsFull);
        }
        if !self.allowed_ips.contains(&prefix) {
            self.allowed_ips.push(prefix);
        }
        Ok(())
    }

    /// Returns the longest matching prefix length among this peer's `allowed_ips`.
    pub fn longest_match(&self, ip: WgIpAddr) -> Option<u8> {
        let mut best: Option<u8> = None;
        for entry in &self.allowed_ips {
            if entry.matches(ip) {
                best = match best {
                    Some(prev) if prev >= entry.prefix_len => Some(prev),
                    _ => Some(entry.prefix_len),
                };
            }
        }
        best
    }
}

/// Result of preparing an outbound fast-path transport packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OutboundPlan {
    pub peer_id: u32,
    pub endpoint: Option<WgEndpoint>,
    pub header: TransportHeader,
    pub send_key: [u8; WG_KEY_LEN],
    pub needs_rekey: bool,
}

/// Result of validating an inbound fast-path transport packet header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InboundMatch {
    pub peer_id: u32,
    pub slot: KeySlot,
    pub header: TransportHeader,
    pub recv_key: [u8; WG_KEY_LEN],
    pub promoted_next: bool,
    pub ciphertext_len: usize,
}

/// WireGuard fast-path peer table with AllowedIPs LPM routing.
#[derive(Clone, Debug, Default)]
pub struct WgPeerTable {
    peers: Vec<WgPeer>,
}

impl WgPeerTable {
    pub const fn new() -> Self {
        Self { peers: Vec::new() }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.peers.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.peers.is_empty()
    }

    pub fn add_peer(&mut self, peer: WgPeer) -> Result<(), WgError> {
        if self.peers.len() >= MAX_WG_PEERS {
            return Err(WgError::PeerTableFull);
        }
        if self.peers.iter().any(|p| p.peer_id == peer.peer_id) {
            return Err(WgError::DuplicatePeerId(peer.peer_id));
        }
        self.peers.push(peer);
        Ok(())
    }

    pub fn remove_peer(&mut self, peer_id: u32) -> Result<(), WgError> {
        let idx = self
            .peers
            .iter()
            .position(|p| p.peer_id == peer_id)
            .ok_or(WgError::PeerNotFound(peer_id))?;
        let mut peer = self.peers.swap_remove(idx);
        if let Some(ref mut k) = peer.keys.current {
            k.zeroize();
        }
        if let Some(ref mut k) = peer.keys.previous {
            k.zeroize();
        }
        if let Some(ref mut k) = peer.keys.next {
            k.zeroize();
        }
        Ok(())
    }

    pub fn peer(&self, peer_id: u32) -> Option<&WgPeer> {
        self.peers.iter().find(|p| p.peer_id == peer_id)
    }

    pub fn peer_mut(&mut self, peer_id: u32) -> Option<&mut WgPeer> {
        self.peers.iter_mut().find(|p| p.peer_id == peer_id)
    }

    /// Cryptokey Routing outbound Longest-Prefix-Match lookup.
    ///
    /// Returns the `peer_id` whose `AllowedIPs` contains the most specific
    /// matching prefix for `dst_ip`.
    pub fn route_outbound(&self, dst_ip: WgIpAddr) -> Option<u32> {
        let mut best_peer: Option<u32> = None;
        let mut best_len: i16 = -1;
        for peer in &self.peers {
            if let Some(plen) = peer.longest_match(dst_ip) {
                if (plen as i16) > best_len {
                    best_len = plen as i16;
                    best_peer = Some(peer.peer_id);
                }
            }
        }
        best_peer
    }

    /// Cryptokey Routing inbound reverse-path verification: checks that the
    /// decrypted inner packet's `src_ip` routes back to `peer_id`.
    pub fn verify_inbound_src(&self, peer_id: u32, src_ip: WgIpAddr) -> bool {
        self.route_outbound(src_ip) == Some(peer_id)
    }

    /// Prepares an outbound Type-4 transport header and key for `dst_ip`.
    pub fn prepare_outbound(
        &mut self,
        dst_ip: WgIpAddr,
        payload_bytes: usize,
        now_ms: u64,
    ) -> Result<OutboundPlan, WgError> {
        let peer_id = self.route_outbound(dst_ip).ok_or(WgError::NoRoute)?;
        let peer = self
            .peer_mut(peer_id)
            .ok_or(WgError::PeerNotFound(peer_id))?;
        let kp = peer.keys.current.as_mut().ok_or(WgError::NoActiveSession)?;
        let counter = kp.next_send_nonce(now_ms)?;
        let header = TransportHeader {
            receiver_index: kp.remote_index,
            counter,
        };
        let send_key = kp.send_key;
        let needs_rekey = kp.needs_rekey(now_ms);
        peer.timers.on_tx(now_ms);
        peer.tx_packets = peer.tx_packets.saturating_add(1);
        peer.tx_bytes = peer.tx_bytes.saturating_add(payload_bytes as u64);
        Ok(OutboundPlan {
            peer_id,
            endpoint: peer.endpoint,
            header,
            send_key,
            needs_rekey,
        })
    }

    /// Validates an inbound Type-4 transport packet's header, session lookup,
    /// expiry, and RFC 6479 256-bit replay window.
    ///
    /// Note: in full AEAD integration, callers can use `ReplayWindow::check`
    /// before Poly1305 verification and `check_and_update` after authentication;
    /// this fast-path helper performs the full stateful step once authenticated.
    pub fn process_inbound(
        &mut self,
        pkt: &[u8],
        now_ms: u64,
        src_endpoint: Option<WgEndpoint>,
        inner_src_ip: Option<WgIpAddr>,
    ) -> Result<InboundMatch, WgError> {
        let (header, ct) = TransportHeader::decode_packet(pkt)?;

        // Locate peer by receiver_index across current / next / previous.
        let mut matched_idx: Option<(usize, KeySlot)> = None;
        for (idx, peer) in self.peers.iter_mut().enumerate() {
            if let Some((slot, _)) = peer.keys.lookup_rx_mut(header.receiver_index) {
                matched_idx = Some((idx, slot));
                break;
            }
        }
        let (peer_idx, slot) = matched_idx.ok_or(WgError::UnknownReceiverIndex(header.receiver_index))?;
        let peer_id = self.peers[peer_idx].peer_id;

        // Optional reverse-path cryptokey routing check on inner source IP.
        if let Some(src_ip) = inner_src_ip {
            if !self.verify_inbound_src(peer_id, src_ip) {
                return Err(WgError::SourceIpNotAllowed);
            }
        }

        let peer = &mut self.peers[peer_idx];
        let (_, kp) = peer
            .keys
            .lookup_rx_mut(header.receiver_index)
            .ok_or(WgError::UnknownReceiverIndex(header.receiver_index))?;

        if kp.is_expired(now_ms) {
            return Err(WgError::SessionExpired);
        }

        match kp.replay.check_and_update(header.counter) {
            ReplayDecision::Accept => {}
            ReplayDecision::Duplicate => {
                peer.replay_drops = peer.replay_drops.saturating_add(1);
                return Err(WgError::ReplayDuplicate);
            }
            ReplayDecision::TooOld => {
                peer.replay_drops = peer.replay_drops.saturating_add(1);
                return Err(WgError::ReplayTooOld);
            }
            ReplayDecision::CounterExhausted => {
                peer.replay_drops = peer.replay_drops.saturating_add(1);
                return Err(WgError::CounterExhausted);
            }
        }

        let recv_key = kp.recv_key;
        let promoted_next = if slot == KeySlot::Next {
            peer.keys.promote_next()
        } else {
            false
        };

        if let Some(ep) = src_endpoint {
            peer.endpoint = Some(ep);
        }
        let is_keepalive_only = ct.len() == WG_AEAD_TAG_LEN;
        peer.timers.on_rx(now_ms, is_keepalive_only);
        peer.rx_packets = peer.rx_packets.saturating_add(1);
        peer.rx_bytes = peer.rx_bytes.saturating_add(ct.len().saturating_sub(WG_AEAD_TAG_LEN) as u64);

        Ok(InboundMatch {
            peer_id,
            slot,
            header,
            recv_key,
            promoted_next,
            ciphertext_len: ct.len(),
        })
    }

    /// Polls timers across all peers and returns `(peer_id, TimerActions)` for
    /// peers that require at least one action.
    pub fn poll_all_timers(&mut self, now_ms: u64) -> Vec<(u32, TimerActions)> {
        let mut actions = Vec::new();
        for peer in &mut self.peers {
            let act = peer.timers.poll(now_ms, &peer.keys);
            if act.drop_expired_keys {
                peer.keys.expire_stale(now_ms);
            }
            if act.send_keepalive || act.initiate_rekey || act.drop_expired_keys {
                actions.push((peer.peer_id, act));
            }
        }
        actions
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_key(seed: u8) -> [u8; WG_KEY_LEN] {
        let mut k = [0u8; WG_KEY_LEN];
        for (i, b) in k.iter_mut().enumerate() {
            *b = seed.wrapping_add(i as u8);
        }
        k
    }

    #[test]
    fn transport_header_encode_decode_roundtrip() {
        let hdr = TransportHeader {
            receiver_index: 0x1234_5678,
            counter: 0x0102_0304_0506_0708,
        };
        let mut buf = [0u8; WG_TRANSPORT_HEADER_LEN];
        assert_eq!(hdr.encode(&mut buf), Ok(WG_TRANSPORT_HEADER_LEN));
        assert_eq!(buf[0], WG_MSG_TYPE_TRANSPORT);
        assert_eq!(&buf[1..4], &[0, 0, 0]);
        assert_eq!(&buf[4..8], &0x1234_5678u32.to_le_bytes());
        assert_eq!(&buf[8..16], &0x0102_0304_0506_0708u64.to_le_bytes());

        let decoded = TransportHeader::decode(&buf).unwrap();
        assert_eq!(decoded, hdr);

        // Full packet roundtrip
        let ct = [0xAAu8; 32];
        let pkt = hdr.encode_packet(&ct).unwrap();
        assert_eq!(pkt.len(), WG_TRANSPORT_HEADER_LEN + 32);
        let (d_hdr, d_ct) = TransportHeader::decode_packet(&pkt).unwrap();
        assert_eq!(d_hdr, hdr);
        assert_eq!(d_ct, &ct);
    }

    #[test]
    fn transport_header_rejects_bad_type_reserved_and_short() {
        assert_eq!(TransportHeader::decode(&[4; 15]), Err(WgError::BufferTooShort));
        let mut bad_type = [0u8; 16];
        bad_type[0] = 1;
        assert_eq!(TransportHeader::decode(&bad_type), Err(WgError::InvalidMessageType(1)));
        let mut bad_res = [0u8; 16];
        bad_res[0] = 4;
        bad_res[2] = 0xFF;
        assert_eq!(
            TransportHeader::decode(&bad_res),
            Err(WgError::NonZeroReserved([0, 0xFF, 0]))
        );
        // Short packet (< 32 bytes)
        let hdr = TransportHeader {
            receiver_index: 1,
            counter: 0,
        };
        assert_eq!(hdr.encode_packet(&[0u8; 15]), Err(WgError::PacketTooShort));
    }

    #[test]
    fn replay_window_in_order_and_duplicates() {
        let mut rw = ReplayWindow::new();
        assert_eq!(rw.highest(), None);
        assert_eq!(rw.check_and_update(0), ReplayDecision::Accept);
        assert_eq!(rw.highest(), Some(0));
        assert_eq!(rw.check_and_update(0), ReplayDecision::Duplicate);

        for c in 1..=300 {
            assert_eq!(rw.check_and_update(c), ReplayDecision::Accept);
            assert_eq!(rw.check_and_update(c), ReplayDecision::Duplicate);
        }
        assert_eq!(rw.highest(), Some(300));
        // 300 - 255 = 45 is still inside window (already seen -> Duplicate)
        assert_eq!(rw.check_and_update(45), ReplayDecision::Duplicate);
        // 300 - 256 = 44 is outside window -> TooOld
        assert_eq!(rw.check_and_update(44), ReplayDecision::TooOld);
    }

    #[test]
    fn replay_window_out_of_order_and_word_boundaries() {
        let mut rw = ReplayWindow::new();
        // Start at 200, then deliver out-of-order packets across all 4 u64 words.
        assert_eq!(rw.check_and_update(200), ReplayDecision::Accept);
        for &c in &[199, 136, 135, 72, 71, 8, 7, 0] {
            assert_eq!(rw.check(c), ReplayDecision::Accept);
            assert_eq!(rw.check_and_update(c), ReplayDecision::Accept);
            assert_eq!(rw.check_and_update(c), ReplayDecision::Duplicate);
        }
        // Advance by 64 (exact word shift) to 264.
        assert_eq!(rw.check_and_update(264), ReplayDecision::Accept);
        // Counter 8 is now delta = 256 -> TooOld; counter 9 is delta = 255 -> Accept.
        assert_eq!(rw.check_and_update(8), ReplayDecision::TooOld);
        assert_eq!(rw.check_and_update(9), ReplayDecision::Accept);
        assert_eq!(rw.check_and_update(9), ReplayDecision::Duplicate);
        // Previously accepted counter 136 (delta = 128) must still be Duplicate.
        assert_eq!(rw.check_and_update(136), ReplayDecision::Duplicate);
        // Unseen counter 137 (delta = 127) must be Accept.
        assert_eq!(rw.check_and_update(137), ReplayDecision::Accept);
    }

    #[test]
    fn replay_window_large_jump_and_exhaustion() {
        let mut rw = ReplayWindow::new();
        assert_eq!(rw.check_and_update(10), ReplayDecision::Accept);
        // Jump by >= 256 clears old bitmap.
        assert_eq!(rw.check_and_update(1000), ReplayDecision::Accept);
        assert_eq!(rw.check_and_update(744), ReplayDecision::TooOld);
        assert_eq!(rw.check_and_update(745), ReplayDecision::Accept);
        assert_eq!(rw.check_and_update(745), ReplayDecision::Duplicate);
        assert_eq!(rw.check_and_update(1000), ReplayDecision::Duplicate);

        // Counter exhaustion boundary.
        assert_eq!(
            rw.check_and_update(REJECT_AFTER_MESSAGES),
            ReplayDecision::CounterExhausted
        );
        assert_eq!(
            rw.check_and_update(u64::MAX),
            ReplayDecision::CounterExhausted
        );
    }

    #[test]
    fn allowed_ips_lpm_v4_and_v6_routing() {
        let mut table = WgPeerTable::new();

        // Peer 1: default route 0.0.0.0/0 and ::/0
        let mut p1 = WgPeer::new(1, sample_key(1), None, 0);
        p1.add_allowed_ip(AllowedIp::new(WgIpAddr::v4(0, 0, 0, 0), 0).unwrap())
            .unwrap();
        p1.add_allowed_ip(AllowedIp::new(WgIpAddr::v6([0; 16]), 0).unwrap())
            .unwrap();

        // Peer 2: 10.0.0.0/8 and fd00::/8
        let mut p2 = WgPeer::new(2, sample_key(2), None, 0);
        p2.add_allowed_ip(AllowedIp::new(WgIpAddr::v4(10, 0, 0, 0), 8).unwrap())
            .unwrap();
        let mut v6_fd = [0u8; 16];
        v6_fd[0] = 0xfd;
        p2.add_allowed_ip(AllowedIp::new(WgIpAddr::v6(v6_fd), 8).unwrap())
            .unwrap();

        // Peer 3: 10.20.30.0/24 and 10.20.30.40/32 and fd00:1234::/32
        let mut p3 = WgPeer::new(3, sample_key(3), None, 0);
        p3.add_allowed_ip(AllowedIp::new(WgIpAddr::v4(10, 20, 30, 0), 24).unwrap())
            .unwrap();
        p3.add_allowed_ip(AllowedIp::new(WgIpAddr::v4(10, 20, 30, 40), 32).unwrap())
            .unwrap();
        let mut v6_fd_sub = [0u8; 16];
        v6_fd_sub[0] = 0xfd;
        v6_fd_sub[2] = 0x12;
        v6_fd_sub[3] = 0x34;
        p3.add_allowed_ip(AllowedIp::new(WgIpAddr::v6(v6_fd_sub), 32).unwrap())
            .unwrap();

        table.add_peer(p1).unwrap();
        table.add_peer(p2).unwrap();
        table.add_peer(p3).unwrap();

        assert_eq!(table.route_outbound(WgIpAddr::v4(1, 1, 1, 1)), Some(1));
        assert_eq!(table.route_outbound(WgIpAddr::v4(10, 1, 2, 3)), Some(2));
        assert_eq!(table.route_outbound(WgIpAddr::v4(10, 20, 30, 99)), Some(3));
        assert_eq!(table.route_outbound(WgIpAddr::v4(10, 20, 30, 40)), Some(3));

        // Reverse-path cryptokey check rejects spoofed source IP from wrong peer.
        assert!(table.verify_inbound_src(3, WgIpAddr::v4(10, 20, 30, 99)));
        assert!(!table.verify_inbound_src(2, WgIpAddr::v4(10, 20, 30, 99)));

        // IPv6 LPM
        let mut v6_other = [0u8; 16];
        v6_other[0] = 0x20;
        assert_eq!(table.route_outbound(WgIpAddr::v6(v6_other)), Some(1));
        let mut v6_fd_other = [0u8; 16];
        v6_fd_other[0] = 0xfd;
        v6_fd_other[2] = 0x99;
        assert_eq!(table.route_outbound(WgIpAddr::v6(v6_fd_other)), Some(2));
        let mut v6_fd_hit = [0u8; 16];
        v6_fd_hit[0] = 0xfd;
        v6_fd_hit[2] = 0x12;
        v6_fd_hit[3] = 0x34;
        v6_fd_hit[15] = 0x01;
        assert_eq!(table.route_outbound(WgIpAddr::v6(v6_fd_hit)), Some(3));

        // Invalid prefix lengths rejected
        assert_eq!(
            AllowedIp::new(WgIpAddr::v4(10, 0, 0, 0), 33),
            Err(WgError::InvalidPrefixLen(33))
        );
        assert_eq!(
            AllowedIp::new(WgIpAddr::v6([0; 16]), 129),
            Err(WgError::InvalidPrefixLen(129))
        );
    }

    #[test]
    fn session_key_rotation_promotion_and_timers() {
        let mut table = WgPeerTable::new();
        let ep1 = WgEndpoint {
            addr: WgIpAddr::v4(198, 51, 100, 10),
            port: 51820,
        };
        let ep2 = WgEndpoint {
            addr: WgIpAddr::v4(203, 0, 113, 55),
            port: 41234,
        };
        let mut peer = WgPeer::new(7, sample_key(7), Some(ep1), 25_000);
        peer.add_allowed_ip(AllowedIp::new(WgIpAddr::v4(10, 99, 0, 0), 16).unwrap())
            .unwrap();
        peer.keys.install_initiator(SessionKeypair::new(
            100,
            200,
            sample_key(10),
            sample_key(11),
            1_000,
            true,
        ));
        table.add_peer(peer).unwrap();

        // Outbound packet uses current keypair (remote_index = 200, counter = 0).
        let plan = table
            .prepare_outbound(WgIpAddr::v4(10, 99, 1, 2), 128, 2_000)
            .unwrap();
        assert_eq!(plan.peer_id, 7);
        assert_eq!(plan.header.receiver_index, 200);
        assert_eq!(plan.header.counter, 0);
        assert!(!plan.needs_rekey);

        // Install responder `next` keypair (local_index = 101).
        table
            .peer_mut(7)
            .unwrap()
            .keys
            .install_responder_next(SessionKeypair::new(
                101,
                201,
                sample_key(20),
                sample_key(21),
                5_000,
                false,
            ));

        // Inbound packet targeting `next` promotes `next` -> `current` and updates roaming endpoint.
        let pkt = TransportHeader {
            receiver_index: 101,
            counter: 0,
        }
        .encode_packet(&[0x55; 48])
        .unwrap();
        let m = table
            .process_inbound(&pkt, 6_000, Some(ep2), Some(WgIpAddr::v4(10, 99, 1, 2)))
            .unwrap();
        assert_eq!(m.peer_id, 7);
        assert_eq!(m.slot, KeySlot::Next);
        assert!(m.promoted_next);
        assert_eq!(table.peer(7).unwrap().endpoint, Some(ep2));
        assert_eq!(table.peer(7).unwrap().keys.current.as_ref().unwrap().local_index, 101);
        assert_eq!(table.peer(7).unwrap().keys.previous.as_ref().unwrap().local_index, 100);

        // Passive keepalive fires 10s after data rx without tx.
        let acts = table.poll_all_timers(16_000);
        assert_eq!(acts.len(), 1);
        assert!(acts[0].1.send_keepalive);
        assert!(!acts[0].1.drop_expired_keys);

        // After REJECT_AFTER_TIME_MS (180s from created_at_ms=5_000 -> 185_000), keys expire.
        let acts_exp = table.poll_all_timers(186_000);
        assert_eq!(acts_exp.len(), 1);
        assert!(acts_exp[0].1.drop_expired_keys);
        assert!(acts_exp[0].1.initiate_rekey);
        assert!(table.peer(7).unwrap().keys.current.is_none());
        assert!(table.peer(7).unwrap().keys.previous.is_none());
    }
}
