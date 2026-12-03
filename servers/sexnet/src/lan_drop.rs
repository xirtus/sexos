// SPDX-License-Identifier: GPL-3.0-only
//! AirDrop-style LAN peer discovery, 6-digit PIN pairing, and verified chunked
//! resumable file drop state machine for `sexnet`.
//!
//! `#![no_std]` + `alloc`, integer-only (no floating-point instructions):
//! - Bounded LAN peer table (`MAX_PEERS = 16`) tracking device name, IPv4/IPv6
//!   endpoint, TTL expiry, and trust state (`Unknown | PinPending | Trusted`).
//! - 6-digit decimal pairing PIN verification using constant-time byte
//!   comparison with TTL expiry and attempt-limit lockout before transfers from
//!   untrusted peers are accepted.
//! - Chunked resumable drop state machine
//!   (`Offer -> Accepted -> Receiving -> Verified | Rejected | Cancelled`) with
//!   path-traversal filename sanitization and incremental 64-bit FNV-1a integrity
//!   verification.

extern crate alloc;

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

/// Maximum simultaneous LAN peers retained in the discovery table.
pub const MAX_PEERS: usize = 16;
/// Maximum UTF-8 byte length of a peer's advertised device name.
pub const MAX_DEVICE_NAME_LEN: usize = 64;
/// Maximum UTF-8 byte length of a sanitized drop filename.
pub const MAX_FILENAME_LEN: usize = 128;
/// Default maximum single-transfer payload size (16 MiB).
pub const DEFAULT_MAX_TRANSFER_BYTES: u64 = 16 * 1024 * 1024;
/// Maximum failed PIN attempts before pairing is locked out and reset.
pub const MAX_PIN_ATTEMPTS: u8 = 5;
/// Standard 64-bit FNV-1a offset basis.
pub const FNV1A_64_OFFSET: u64 = 0xcbf29ce484222325;
/// Standard 64-bit FNV-1a prime.
pub const FNV1A_64_PRIME: u64 = 0x00000100000001b3;

/// Unique peer identifier (e.g., 64-bit device fingerprint / discovery ID).
pub type PeerId = u64;
/// Unique transfer identifier.
pub type TransferId = u64;

/// IPv4 or IPv6 LAN address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LanAddr {
    V4([u8; 4]),
    V6([u8; 16]),
}

/// Network endpoint advertised by a LAN peer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LanEndpoint {
    pub addr: LanAddr,
    pub port: u16,
}

/// Trust state of a discovered LAN peer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeerTrust {
    Unknown,
    PinPending,
    Trusted,
}

/// 6-digit ASCII decimal pairing PIN (`"000000"` ..= `"999999"`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PairingPin {
    digits: [u8; 6],
}

impl PairingPin {
    /// Parses a 6-digit ASCII decimal PIN string.
    pub fn parse(s: &str) -> Result<Self, LanDropError> {
        let bytes = s.as_bytes();
        if bytes.len() != 6 || !bytes.iter().all(|b| b.is_ascii_digit()) {
            return Err(LanDropError::InvalidPinFormat);
        }
        let mut digits = [0u8; 6];
        digits.copy_from_slice(bytes);
        Ok(Self { digits })
    }

    /// Constructs a 6-digit PIN from a numeric value in `0..=999_999`.
    pub fn from_u32(value: u32) -> Result<Self, LanDropError> {
        if value > 999_999 {
            return Err(LanDropError::InvalidPinFormat);
        }
        let mut n = value;
        let mut digits = [b'0'; 6];
        for i in (0..6).rev() {
            digits[i] = b'0' + (n % 10) as u8;
            n /= 10;
        }
        Ok(Self { digits })
    }

    /// Returns the raw 6 ASCII digit bytes.
    #[inline]
    pub const fn as_bytes(&self) -> &[u8; 6] {
        &self.digits
    }

    /// Compares two 6-digit PINs in constant time without early exit.
    #[inline]
    pub fn ct_eq(&self, other: &Self) -> bool {
        constant_time_eq_6(&self.digits, &other.digits)
    }
}

/// Constant-time equality check over 6-byte slices.
///
/// Always inspects all 6 bytes and feeds the XOR accumulator through
/// `core::hint::black_box` to prevent short-circuiting branches.
#[inline(never)]
pub fn constant_time_eq_6(a: &[u8; 6], b: &[u8; 6]) -> bool {
    let mut diff: u8 = 0;
    let mut i = 0;
    while i < 6 {
        diff |= core::hint::black_box(a[i]) ^ core::hint::black_box(b[i]);
        i += 1;
    }
    core::hint::black_box(diff) == 0
}

/// Incremental 64-bit FNV-1a hasher for transfer integrity verification.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fnv1a64 {
    state: u64,
}

impl Default for Fnv1a64 {
    fn default() -> Self {
        Self::new()
    }
}

impl Fnv1a64 {
    /// Creates a new FNV-1a 64-bit hasher initialized to [`FNV1A_64_OFFSET`].
    #[inline]
    pub const fn new() -> Self {
        Self {
            state: FNV1A_64_OFFSET,
        }
    }

    /// Feeds a chunk of bytes into the hash state.
    #[inline]
    pub fn update(&mut self, data: &[u8]) {
        let mut h = self.state;
        for &b in data {
            h ^= b as u64;
            h = h.wrapping_mul(FNV1A_64_PRIME);
        }
        self.state = h;
    }

    /// Returns the current 64-bit FNV-1a digest.
    #[inline]
    pub const fn finish(&self) -> u64 {
        self.state
    }
}

/// Computes the 64-bit FNV-1a digest of `data` in one pass.
#[inline]
pub fn fnv1a_64(data: &[u8]) -> u64 {
    let mut h = Fnv1a64::new();
    h.update(data);
    h.finish()
}

/// Sanitizes an untrusted drop filename against path traversal and control bytes.
///
/// - Rejects NUL bytes and ASCII control characters (`< 0x20` or `0x7F`).
/// - Strips directory prefixes separated by `/` or `\`, keeping only the final
///   non-empty path component.
/// - Rejects `.`, `..`, any component containing `..`, or empty names.
/// - Replaces filesystem-reserved punctuation (`:`, `*`, `?`, `<`, `>`, `|`)
///   with `_` and bounds the result to [`MAX_FILENAME_LEN`] UTF-8 bytes.
pub fn sanitize_filename(raw: &str) -> Result<String, LanDropError> {
    if raw.is_empty() {
        return Err(LanDropError::InvalidFilename);
    }
    for &b in raw.as_bytes() {
        if b == 0 || b < 0x20 || b == 0x7f {
            return Err(LanDropError::InvalidFilename);
        }
    }

    // Take the last non-empty segment after splitting on both POSIX and Windows separators.
    let mut candidate = "";
    for seg in raw.split(|c| c == '/' || c == '\\') {
        let s = seg.trim();
        if !s.is_empty() {
            candidate = s;
        }
    }

    if candidate.is_empty()
        || candidate == "."
        || candidate == ".."
        || candidate.contains("..")
        || candidate.bytes().all(|b| b == b'.')
    {
        return Err(LanDropError::InvalidFilename);
    }

    let mut clean = String::new();
    for ch in candidate.chars() {
        let mapped = match ch {
            ':' | '*' | '?' | '<' | '>' | '|' => '_',
            c => c,
        };
        if clean.len() + mapped.len_utf8() > MAX_FILENAME_LEN {
            break;
        }
        clean.push(mapped);
    }

    if clean.is_empty() || clean == "." || clean == ".." {
        return Err(LanDropError::InvalidFilename);
    }

    Ok(clean)
}

/// A discovered LAN peer stored in [`LanDropSession`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LanPeer {
    pub id: PeerId,
    pub device_name: String,
    pub endpoint: LanEndpoint,
    pub trust: PeerTrust,
    pub last_seen_ms: u64,
    pub ttl_ms: u64,
    pending_pin: Option<PairingPin>,
    pin_expires_ms: u64,
    pin_attempts: u8,
}

impl LanPeer {
    /// Returns `true` if this peer's discovery TTL has elapsed at `now_ms`.
    #[inline]
    pub fn is_expired(&self, now_ms: u64) -> bool {
        now_ms.saturating_sub(self.last_seen_ms) >= self.ttl_ms
    }
}

/// State machine for a chunked resumable file drop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropState {
    Offer,
    Accepted,
    Receiving,
    Verified,
    Rejected,
    Cancelled,
}

/// Incoming file drop offer metadata.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DropOffer<'a> {
    pub transfer_id: TransferId,
    pub peer_id: PeerId,
    pub filename: &'a str,
    pub total_bytes: u64,
    pub chunk_size: u32,
    pub expected_fnv1a: u64,
}

/// Acknowledgement returned after processing a chunk in [`LanDropSession::push_chunk`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChunkAck {
    pub transfer_id: TransferId,
    pub next_expected_chunk: u32,
    pub received_bytes: u64,
    pub state: DropState,
    pub duplicate: bool,
}

/// Read-only view of an active or completed drop transfer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TransferSummary {
    pub transfer_id: TransferId,
    pub peer_id: PeerId,
    pub filename: String,
    pub total_bytes: u64,
    pub chunk_size: u32,
    pub received_bytes: u64,
    pub next_chunk_index: u32,
    pub expected_fnv1a: u64,
    pub state: DropState,
}

#[derive(Clone, Debug)]
struct DropTransfer {
    id: TransferId,
    peer_id: PeerId,
    filename: String,
    total_bytes: u64,
    chunk_size: u32,
    expected_fnv1a: u64,
    state: DropState,
    received_bytes: u64,
    next_chunk_index: u32,
    hasher: Fnv1a64,
    payload: Vec<u8>,
}

impl DropTransfer {
    fn summary(&self) -> TransferSummary {
        TransferSummary {
            transfer_id: self.id,
            peer_id: self.peer_id,
            filename: self.filename.clone(),
            total_bytes: self.total_bytes,
            chunk_size: self.chunk_size,
            received_bytes: self.received_bytes,
            next_chunk_index: self.next_chunk_index,
            expected_fnv1a: self.expected_fnv1a,
            state: self.state,
        }
    }
}

/// Errors returned by [`LanDropSession`] operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LanDropError {
    PeerTableFull,
    PeerNotFound,
    PeerExpired,
    PeerUntrusted,
    InvalidDeviceName,
    InvalidTtl,
    InvalidPinFormat,
    PairingNotPending,
    PinExpired,
    PinMismatch,
    PinLockedOut,
    InvalidFilename,
    InvalidChunkSize,
    TransferTooLarge,
    DuplicateTransferId,
    TransferNotFound,
    InvalidStateTransition,
    OutOfOrderChunk { expected: u32, got: u32 },
    OffsetMismatch { expected: u64, got: u64 },
    ChunkOverflow,
    ChecksumMismatch { expected: u64, actual: u64 },
    PayloadNotVerified,
}

/// AirDrop-style LAN peer discovery and verified file drop session manager.
#[derive(Clone, Debug)]
pub struct LanDropSession {
    peers: Vec<LanPeer>,
    transfers: BTreeMap<TransferId, DropTransfer>,
    max_transfer_bytes: u64,
}

impl Default for LanDropSession {
    fn default() -> Self {
        Self::new()
    }
}

impl LanDropSession {
    /// Creates a new [`LanDropSession`] with [`DEFAULT_MAX_TRANSFER_BYTES`].
    pub const fn new() -> Self {
        Self {
            peers: Vec::new(),
            transfers: BTreeMap::new(),
            max_transfer_bytes: DEFAULT_MAX_TRANSFER_BYTES,
        }
    }

    /// Creates a new [`LanDropSession`] with a custom maximum transfer size cap.
    pub const fn with_max_transfer_bytes(max_transfer_bytes: u64) -> Self {
        Self {
            peers: Vec::new(),
            transfers: BTreeMap::new(),
            max_transfer_bytes,
        }
    }

    /// Returns the number of peers currently in the table.
    #[inline]
    pub fn peer_count(&self) -> usize {
        self.peers.len()
    }

    /// Returns a slice of all currently retained peers.
    #[inline]
    pub fn peers(&self) -> &[LanPeer] {
        &self.peers
    }

    /// Looks up a peer by [`PeerId`].
    pub fn peer(&self, peer_id: PeerId) -> Option<&LanPeer> {
        self.peers.iter().find(|p| p.id == peer_id)
    }

    /// Evicts all peers whose discovery TTL has expired at `now_ms`.
    /// Returns the number of evicted peers.
    pub fn expire_peers(&mut self, now_ms: u64) -> usize {
        let before = self.peers.len();
        self.peers.retain(|p| !p.is_expired(now_ms));
        before - self.peers.len()
    }

    /// Registers or refreshes a discovered LAN peer in the bounded 16-peer table.
    ///
    /// Existing peers preserve their [`PeerTrust`] state and pending PIN while
    /// refreshing their device name, endpoint, `last_seen_ms`, and `ttl_ms`.
    pub fn announce_peer(
        &mut self,
        peer_id: PeerId,
        device_name: &str,
        endpoint: LanEndpoint,
        now_ms: u64,
        ttl_ms: u64,
    ) -> Result<&LanPeer, LanDropError> {
        if ttl_ms == 0 {
            return Err(LanDropError::InvalidTtl);
        }
        let clean_name = sanitize_device_name(device_name)?;

        // Reclaim expired peers first so stale entries never block fresh ones.
        self.expire_peers(now_ms);

        if let Some(pos) = self.peers.iter().position(|p| p.id == peer_id) {
            let p = &mut self.peers[pos];
            p.device_name = clean_name;
            p.endpoint = endpoint;
            p.last_seen_ms = now_ms;
            p.ttl_ms = ttl_ms;
            return Ok(&self.peers[pos]);
        }

        if self.peers.len() >= MAX_PEERS {
            return Err(LanDropError::PeerTableFull);
        }

        self.peers.push(LanPeer {
            id: peer_id,
            device_name: clean_name,
            endpoint,
            trust: PeerTrust::Unknown,
            last_seen_ms: now_ms,
            ttl_ms,
            pending_pin: None,
            pin_expires_ms: 0,
            pin_attempts: 0,
        });
        Ok(self.peers.last().expect("just pushed"))
    }

    /// Starts 6-digit PIN pairing for a discovered peer, transitioning it to
    /// [`PeerTrust::PinPending`].
    pub fn begin_pairing(
        &mut self,
        peer_id: PeerId,
        expected_pin: PairingPin,
        now_ms: u64,
        pin_ttl_ms: u64,
    ) -> Result<(), LanDropError> {
        if pin_ttl_ms == 0 {
            return Err(LanDropError::InvalidTtl);
        }
        let peer = self
            .peers
            .iter_mut()
            .find(|p| p.id == peer_id)
            .ok_or(LanDropError::PeerNotFound)?;
        if peer.is_expired(now_ms) {
            return Err(LanDropError::PeerExpired);
        }
        peer.trust = PeerTrust::PinPending;
        peer.pending_pin = Some(expected_pin);
        peer.pin_expires_ms = now_ms.saturating_add(pin_ttl_ms);
        peer.pin_attempts = 0;
        Ok(())
    }

    /// Verifies a submitted 6-digit pairing PIN in constant time.
    ///
    /// On success, transitions the peer to [`PeerTrust::Trusted`] and clears
    /// the stored PIN. After [`MAX_PIN_ATTEMPTS`] failed attempts, resets the
    /// peer to [`PeerTrust::Unknown`] and returns [`LanDropError::PinLockedOut`].
    pub fn verify_pairing_pin(
        &mut self,
        peer_id: PeerId,
        submitted_pin: PairingPin,
        now_ms: u64,
    ) -> Result<(), LanDropError> {
        let peer = self
            .peers
            .iter_mut()
            .find(|p| p.id == peer_id)
            .ok_or(LanDropError::PeerNotFound)?;
        if peer.is_expired(now_ms) {
            return Err(LanDropError::PeerExpired);
        }
        if peer.trust != PeerTrust::PinPending {
            return Err(LanDropError::PairingNotPending);
        }
        let Some(expected) = peer.pending_pin else {
            peer.trust = PeerTrust::Unknown;
            return Err(LanDropError::PairingNotPending);
        };
        if now_ms >= peer.pin_expires_ms {
            peer.trust = PeerTrust::Unknown;
            peer.pending_pin = None;
            peer.pin_attempts = 0;
            return Err(LanDropError::PinExpired);
        }

        if expected.ct_eq(&submitted_pin) {
            peer.trust = PeerTrust::Trusted;
            peer.pending_pin = None;
            peer.pin_attempts = 0;
            Ok(())
        } else {
            peer.pin_attempts = peer.pin_attempts.saturating_add(1);
            if peer.pin_attempts >= MAX_PIN_ATTEMPTS {
                peer.trust = PeerTrust::Unknown;
                peer.pending_pin = None;
                peer.pin_attempts = 0;
                Err(LanDropError::PinLockedOut)
            } else {
                Err(LanDropError::PinMismatch)
            }
        }
    }

    /// Revokes trust for a peer, returning it to [`PeerTrust::Unknown`].
    pub fn revoke_trust(&mut self, peer_id: PeerId) -> Result<(), LanDropError> {
        let peer = self
            .peers
            .iter_mut()
            .find(|p| p.id == peer_id)
            .ok_or(LanDropError::PeerNotFound)?;
        peer.trust = PeerTrust::Unknown;
        peer.pending_pin = None;
        peer.pin_attempts = 0;
        Ok(())
    }

    /// Registers an incoming file drop offer in [`DropState::Offer`].
    ///
    /// Requires the peer to be present, unexpired, and [`PeerTrust::Trusted`].
    /// Sanitizes `offer.filename` against path traversal before accepting the offer.
    pub fn receive_offer(
        &mut self,
        offer: DropOffer<'_>,
        now_ms: u64,
    ) -> Result<TransferSummary, LanDropError> {
        let peer = self
            .peers
            .iter()
            .find(|p| p.id == offer.peer_id)
            .ok_or(LanDropError::PeerNotFound)?;
        if peer.is_expired(now_ms) {
            return Err(LanDropError::PeerExpired);
        }
        if peer.trust != PeerTrust::Trusted {
            return Err(LanDropError::PeerUntrusted);
        }
        if offer.chunk_size == 0 {
            return Err(LanDropError::InvalidChunkSize);
        }
        if offer.total_bytes > self.max_transfer_bytes {
            return Err(LanDropError::TransferTooLarge);
        }
        if self.transfers.contains_key(&offer.transfer_id) {
            return Err(LanDropError::DuplicateTransferId);
        }

        let filename = sanitize_filename(offer.filename)?;
        let transfer = DropTransfer {
            id: offer.transfer_id,
            peer_id: offer.peer_id,
            filename,
            total_bytes: offer.total_bytes,
            chunk_size: offer.chunk_size,
            expected_fnv1a: offer.expected_fnv1a,
            state: DropState::Offer,
            received_bytes: 0,
            next_chunk_index: 0,
            hasher: Fnv1a64::new(),
            payload: Vec::new(),
        };
        let summary = transfer.summary();
        self.transfers.insert(offer.transfer_id, transfer);
        Ok(summary)
    }

    /// Transitions a transfer from [`DropState::Offer`] to [`DropState::Accepted`].
    pub fn accept_transfer(&mut self, transfer_id: TransferId) -> Result<DropState, LanDropError> {
        let peer_id = self
            .transfers
            .get(&transfer_id)
            .ok_or(LanDropError::TransferNotFound)?
            .peer_id;
        let trusted = self
            .peers
            .iter()
            .any(|p| p.id == peer_id && p.trust == PeerTrust::Trusted);
        if !trusted {
            return Err(LanDropError::PeerUntrusted);
        }

        let xfer = self
            .transfers
            .get_mut(&transfer_id)
            .ok_or(LanDropError::TransferNotFound)?;
        if xfer.state != DropState::Offer {
            return Err(LanDropError::InvalidStateTransition);
        }
        xfer.state = DropState::Accepted;
        Ok(xfer.state)
    }

    /// Transitions a transfer from [`DropState::Offer`] to [`DropState::Rejected`].
    pub fn reject_transfer(&mut self, transfer_id: TransferId) -> Result<DropState, LanDropError> {
        let xfer = self
            .transfers
            .get_mut(&transfer_id)
            .ok_or(LanDropError::TransferNotFound)?;
        if xfer.state != DropState::Offer {
            return Err(LanDropError::InvalidStateTransition);
        }
        xfer.state = DropState::Rejected;
        xfer.payload.clear();
        Ok(xfer.state)
    }

    /// Cancels an in-flight transfer (`Offer | Accepted | Receiving -> Cancelled`)
    /// and releases any buffered partial payload.
    pub fn cancel_transfer(&mut self, transfer_id: TransferId) -> Result<DropState, LanDropError> {
        let xfer = self
            .transfers
            .get_mut(&transfer_id)
            .ok_or(LanDropError::TransferNotFound)?;
        match xfer.state {
            DropState::Offer | DropState::Accepted | DropState::Receiving => {
                xfer.state = DropState::Cancelled;
                xfer.payload.clear();
                Ok(xfer.state)
            }
            _ => Err(LanDropError::InvalidStateTransition),
        }
    }

    /// Returns `(next_chunk_index, received_bytes)` so a reconnecting sender
    /// can resume an interrupted transfer from the exact last committed chunk.
    pub fn resume_offset(&self, transfer_id: TransferId) -> Result<(u32, u64), LanDropError> {
        let xfer = self
            .transfers
            .get(&transfer_id)
            .ok_or(LanDropError::TransferNotFound)?;
        match xfer.state {
            DropState::Accepted | DropState::Receiving => {
                Ok((xfer.next_chunk_index, xfer.received_bytes))
            }
            _ => Err(LanDropError::InvalidStateTransition),
        }
    }

    /// Feeds the next chunk into an `Accepted` or `Receiving` transfer.
    ///
    /// - Re-transmitted already-committed chunks (`chunk_index < next_chunk_index`)
    ///   are idempotently acknowledged with `duplicate: true` for clean resume.
    /// - Out-of-order future chunks are rejected with [`LanDropError::OutOfOrderChunk`].
    /// - Once `received_bytes == total_bytes`, finalizes the 64-bit FNV-1a digest
    ///   and transitions to [`DropState::Verified`] on match or
    ///   [`DropState::Rejected`] on mismatch.
    pub fn push_chunk(
        &mut self,
        transfer_id: TransferId,
        chunk_index: u32,
        offset: u64,
        data: &[u8],
    ) -> Result<ChunkAck, LanDropError> {
        let xfer = self
            .transfers
            .get_mut(&transfer_id)
            .ok_or(LanDropError::TransferNotFound)?;

        match xfer.state {
            DropState::Accepted => xfer.state = DropState::Receiving,
            DropState::Receiving => {}
            _ => return Err(LanDropError::InvalidStateTransition),
        }

        // Resumable idempotency: acknowledge already-committed chunks cleanly.
        if chunk_index < xfer.next_chunk_index {
            return Ok(ChunkAck {
                transfer_id,
                next_expected_chunk: xfer.next_chunk_index,
                received_bytes: xfer.received_bytes,
                state: xfer.state,
                duplicate: true,
            });
        }

        if chunk_index > xfer.next_chunk_index {
            return Err(LanDropError::OutOfOrderChunk {
                expected: xfer.next_chunk_index,
                got: chunk_index,
            });
        }

        if offset != xfer.received_bytes {
            return Err(LanDropError::OffsetMismatch {
                expected: xfer.received_bytes,
                got: offset,
            });
        }

        if data.len() > xfer.chunk_size as usize {
            return Err(LanDropError::ChunkOverflow);
        }

        let new_received = xfer
            .received_bytes
            .checked_add(data.len() as u64)
            .ok_or(LanDropError::ChunkOverflow)?;
        if new_received > xfer.total_bytes {
            return Err(LanDropError::ChunkOverflow);
        }

        xfer.hasher.update(data);
        xfer.payload.extend_from_slice(data);
        xfer.received_bytes = new_received;
        xfer.next_chunk_index = xfer.next_chunk_index.saturating_add(1);

        if xfer.received_bytes == xfer.total_bytes {
            let actual = xfer.hasher.finish();
            if actual == xfer.expected_fnv1a {
                xfer.state = DropState::Verified;
            } else {
                xfer.state = DropState::Rejected;
                xfer.payload.clear();
                return Err(LanDropError::ChecksumMismatch {
                    expected: xfer.expected_fnv1a,
                    actual,
                });
            }
        }

        Ok(ChunkAck {
            transfer_id,
            next_expected_chunk: xfer.next_chunk_index,
            received_bytes: xfer.received_bytes,
            state: xfer.state,
            duplicate: false,
        })
    }

    /// Returns a summary snapshot of a transfer by ID.
    pub fn transfer(&self, transfer_id: TransferId) -> Option<TransferSummary> {
        self.transfers.get(&transfer_id).map(DropTransfer::summary)
    }

    /// Takes ownership of the verified payload bytes once a transfer reaches
    /// [`DropState::Verified`].
    pub fn take_verified_payload(
        &mut self,
        transfer_id: TransferId,
    ) -> Result<Vec<u8>, LanDropError> {
        let xfer = self
            .transfers
            .get_mut(&transfer_id)
            .ok_or(LanDropError::TransferNotFound)?;
        if xfer.state != DropState::Verified {
            return Err(LanDropError::PayloadNotVerified);
        }
        Ok(core::mem::take(&mut xfer.payload))
    }
}

fn sanitize_device_name(raw: &str) -> Result<String, LanDropError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(LanDropError::InvalidDeviceName);
    }
    for &b in trimmed.as_bytes() {
        if b == 0 || b < 0x20 || b == 0x7f {
            return Err(LanDropError::InvalidDeviceName);
        }
    }
    let mut out = String::new();
    for ch in trimmed.chars() {
        if out.len() + ch.len_utf8() > MAX_DEVICE_NAME_LEN {
            break;
        }
        out.push(ch);
    }
    if out.is_empty() {
        return Err(LanDropError::InvalidDeviceName);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::format;

    fn ep_v4(last_octet: u8) -> LanEndpoint {
        LanEndpoint {
            addr: LanAddr::V4([192, 168, 1, last_octet]),
            port: 5353,
        }
    }

    fn ep_v6() -> LanEndpoint {
        LanEndpoint {
            addr: LanAddr::V6([
                0xfe, 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x42,
            ]),
            port: 5353,
        }
    }

    #[test]
    fn peer_table_capacity_and_ttl_expiry() {
        let mut sess = LanDropSession::new();
        for i in 0..MAX_PEERS as u64 {
            let name = format!("Peer-{i}");
            let ep = if i == 0 { ep_v6() } else { ep_v4((i + 10) as u8) };
            sess.announce_peer(i + 1, &name, ep, 1_000, 5_000)
                .expect("peer fits");
        }
        assert_eq!(sess.peer_count(), MAX_PEERS);

        // 17th peer rejected while all 16 are still live.
        assert_eq!(
            sess.announce_peer(99, "Overflow", ep_v4(99), 2_000, 5_000),
            Err(LanDropError::PeerTableFull)
        );

        // Refresh peer 1 at t=4_000 so it stays alive past t=6_000.
        sess.announce_peer(1, "Peer-0-Refreshed", ep_v6(), 4_000, 5_000)
            .expect("refresh existing peer");

        // At t=6_000, peers 2..=16 have expired (last_seen=1_000, ttl=5_000), leaving only peer 1.
        let evicted = sess.expire_peers(6_000);
        assert_eq!(evicted, 15);
        assert_eq!(sess.peer_count(), 1);
        assert_eq!(sess.peer(1).unwrap().device_name, "Peer-0-Refreshed");

        // Now new peer 99 can be announced cleanly.
        sess.announce_peer(99, "FreshPeer", ep_v4(99), 6_000, 5_000)
            .expect("peer fits after expiry");
        assert_eq!(sess.peer_count(), 2);
    }

    #[test]
    fn six_digit_pin_pairing_constant_time_and_trust_gate() {
        let mut sess = LanDropSession::new();
        sess.announce_peer(7, "MacBook-LAN", ep_v4(42), 100, 30_000)
            .unwrap();

        let payload = b"secret document bytes";
        let offer = DropOffer {
            transfer_id: 1,
            peer_id: 7,
            filename: "notes.txt",
            total_bytes: payload.len() as u64,
            chunk_size: 16,
            expected_fnv1a: fnv1a_64(payload),
        };

        // Untrusted peer cannot send an offer.
        assert_eq!(sess.receive_offer(offer, 200), Err(LanDropError::PeerUntrusted));

        // PIN format validation.
        assert_eq!(PairingPin::parse("12345"), Err(LanDropError::InvalidPinFormat));
        assert_eq!(PairingPin::parse("12345a"), Err(LanDropError::InvalidPinFormat));
        let expected = PairingPin::from_u32(4_209).unwrap();
        assert_eq!(expected.as_bytes(), b"004209");
        let wrong = PairingPin::parse("004208").unwrap();
        assert!(!expected.ct_eq(&wrong));
        assert!(expected.ct_eq(&PairingPin::parse("004209").unwrap()));

        // Begin pairing -> PinPending; still cannot offer until verified.
        sess.begin_pairing(7, expected, 200, 10_000).unwrap();
        assert_eq!(sess.peer(7).unwrap().trust, PeerTrust::PinPending);
        assert_eq!(sess.receive_offer(offer, 250), Err(LanDropError::PeerUntrusted));

        // Wrong PIN fails without trusting.
        assert_eq!(
            sess.verify_pairing_pin(7, wrong, 300),
            Err(LanDropError::PinMismatch)
        );
        assert_eq!(sess.peer(7).unwrap().trust, PeerTrust::PinPending);

        // Correct PIN promotes peer to Trusted.
        sess.verify_pairing_pin(7, PairingPin::parse("004209").unwrap(), 400)
            .unwrap();
        assert_eq!(sess.peer(7).unwrap().trust, PeerTrust::Trusted);

        // Now offer succeeds.
        let summary = sess.receive_offer(offer, 500).unwrap();
        assert_eq!(summary.state, DropState::Offer);

        // Lockout check after MAX_PIN_ATTEMPTS failures.
        sess.revoke_trust(7).unwrap();
        sess.begin_pairing(7, expected, 600, 10_000).unwrap();
        for attempt in 1..MAX_PIN_ATTEMPTS {
            assert_eq!(
                sess.verify_pairing_pin(7, wrong, 600 + attempt as u64),
                Err(LanDropError::PinMismatch)
            );
        }
        assert_eq!(
            sess.verify_pairing_pin(7, wrong, 700),
            Err(LanDropError::PinLockedOut)
        );
        assert_eq!(sess.peer(7).unwrap().trust, PeerTrust::Unknown);
    }

    #[test]
    fn filename_path_traversal_sanitization() {
        assert_eq!(sanitize_filename("../../etc/passwd").unwrap(), "passwd");
        assert_eq!(
            sanitize_filename("..\\..\\Windows\\System32\\cmd.exe").unwrap(),
            "cmd.exe"
        );
        assert_eq!(sanitize_filename("  /tmp/my:report?.pdf ").unwrap(), "my_report_.pdf");
        assert_eq!(sanitize_filename(".."), Err(LanDropError::InvalidFilename));
        assert_eq!(sanitize_filename("."), Err(LanDropError::InvalidFilename));
        assert_eq!(sanitize_filename("/../../../"), Err(LanDropError::InvalidFilename));
        assert_eq!(sanitize_filename("bad\0name.txt"), Err(LanDropError::InvalidFilename));
        assert_eq!(sanitize_filename("bad\nname.txt"), Err(LanDropError::InvalidFilename));
        assert_eq!(sanitize_filename(""), Err(LanDropError::InvalidFilename));
    }

    #[test]
    fn chunked_resumable_drop_integrity_and_state_transitions() {
        let mut sess = LanDropSession::new();
        sess.announce_peer(1, "Studio-Box", ep_v4(5), 0, 60_000)
            .unwrap();
        let pin = PairingPin::parse("654321").unwrap();
        sess.begin_pairing(1, pin, 10, 5_000).unwrap();
        sess.verify_pairing_pin(1, pin, 20).unwrap();

        let payload = b"hello from air-drop style chunked resumable transfer!";
        let digest = fnv1a_64(payload);

        let offer = DropOffer {
            transfer_id: 100,
            peer_id: 1,
            filename: "../../../incoming/photo.png",
            total_bytes: payload.len() as u64,
            chunk_size: 20,
            expected_fnv1a: digest,
        };
        let summary = sess.receive_offer(offer, 30).unwrap();
        assert_eq!(summary.filename, "photo.png");
        assert_eq!(summary.state, DropState::Offer);

        // Cannot push chunks before Accepted.
        assert_eq!(
            sess.push_chunk(100, 0, 0, &payload[..20]),
            Err(LanDropError::InvalidStateTransition)
        );

        assert_eq!(sess.accept_transfer(100).unwrap(), DropState::Accepted);

        // Chunk 0 -> Receiving.
        let ack0 = sess.push_chunk(100, 0, 0, &payload[..20]).unwrap();
        assert_eq!(ack0.state, DropState::Receiving);
        assert_eq!(ack0.next_expected_chunk, 1);
        assert_eq!(ack0.received_bytes, 20);
        assert!(!ack0.duplicate);

        // Out-of-order chunk 2 rejected.
        assert_eq!(
            sess.push_chunk(100, 2, 40, &payload[40..]),
            Err(LanDropError::OutOfOrderChunk {
                expected: 1,
                got: 2
            })
        );

        // Simulate disconnect & resume: query resume_offset and re-send chunk 0 idempotently.
        assert_eq!(sess.resume_offset(100).unwrap(), (1, 20));
        let dup0 = sess.push_chunk(100, 0, 0, &payload[..20]).unwrap();
        assert!(dup0.duplicate);
        assert_eq!(dup0.next_expected_chunk, 1);
        assert_eq!(dup0.received_bytes, 20);

        // Send remaining chunks 1 and 2 -> Verified.
        let ack1 = sess.push_chunk(100, 1, 20, &payload[20..40]).unwrap();
        assert_eq!(ack1.state, DropState::Receiving);
        let ack2 = sess.push_chunk(100, 2, 40, &payload[40..]).unwrap();
        assert_eq!(ack2.state, DropState::Verified);
        assert_eq!(ack2.received_bytes, payload.len() as u64);

        let received = sess.take_verified_payload(100).unwrap();
        assert_eq!(received.as_slice(), payload);

        // Checksum mismatch transitions transfer to Rejected.
        let bad_offer = DropOffer {
            transfer_id: 101,
            peer_id: 1,
            filename: "corrupt.bin",
            total_bytes: 8,
            chunk_size: 8,
            expected_fnv1a: digest ^ 0x1,
        };
        sess.receive_offer(bad_offer, 40).unwrap();
        sess.accept_transfer(101).unwrap();
        let err = sess.push_chunk(101, 0, 0, b"12345678").unwrap_err();
        assert!(matches!(err, LanDropError::ChecksumMismatch { .. }));
        assert_eq!(sess.transfer(101).unwrap().state, DropState::Rejected);
        assert_eq!(
            sess.take_verified_payload(101),
            Err(LanDropError::PayloadNotVerified)
        );

        // Cancel flow transitions Receiving -> Cancelled.
        let cancel_offer = DropOffer {
            transfer_id: 102,
            peer_id: 1,
            filename: "abort.bin",
            total_bytes: 16,
            chunk_size: 8,
            expected_fnv1a: fnv1a_64(b"0123456789abcdef"),
        };
        sess.receive_offer(cancel_offer, 50).unwrap();
        sess.accept_transfer(102).unwrap();
        sess.push_chunk(102, 0, 0, b"01234567").unwrap();
        assert_eq!(sess.cancel_transfer(102).unwrap(), DropState::Cancelled);
        assert_eq!(sess.transfer(102).unwrap().state, DropState::Cancelled);
    }
}
