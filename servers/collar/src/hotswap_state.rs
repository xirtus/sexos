// SPDX-License-Identifier: GPL-3.0-only
//! Collar Zero-Drop Live `hotswap` State Capsule (`#![no_std]` + `alloc`).
//!
//! Captures and restores security-critical Collar policy-server state across a
//! live `hotswap` with **zero capability inflation**, **monotonic prompt-taint
//! preservation**, **unbroken SHA-256 audit chain continuity**, and a strict
//! **fail-closed default** on any corrupt or tampered capsule:
//!
//! - [`PreservedCapGrant`]: active least-privilege capability grants
//!   (`pd_id`, `cap_bits`, `expires_at_ms`, `revoked`), automatically pruning
//!   expired and revoked grants on hydrate.
//! - [`PreservedTaintMark`]: `AiAgentGuard` session taint marks that are
//!   strictly monotonic across `hotswap` — a [`TaintMarkState::Tainted`] mark
//!   can never be lowered to [`TaintMarkState::Clean`] or
//!   [`TaintMarkState::LocalWorkspace`].
//! - [`PreservedAuditTip`]: tamper-evident SHA-256 audit ring tip
//!   (`last_seq`, `last_entry_hash`) using the exact `sexos.collar.audit.v1`
//!   hash-chaining layout so the replacement Collar instance continues the
//!   audit chain seamlessly with zero gap.
//! - **Zero-Capability-Inflation Proof**: [`CollarHotswapCapsule::cap_bits_digest`]
//!   commits to the canonical active capability-bit map at export time;
//!   [`hydrate_collar_state`] verifies the digest, forbids clock rollback that
//!   could resurrect expired grants, and proves every hydrated PD's effective
//!   `cap_bits` is a subset of its exported active `cap_bits`.
//! - **Fail-Closed Default**: on any serialization corruption, SHA-256 tamper,
//!   digest mismatch, or clock rollback, hydration returns a fail-closed
//!   [`CollarLiveState`] that denies all non-baseline requests until
//!   explicitly re-authorized.
//!
//! Pure integer math only (`+soft-float` safe), `#![forbid(unsafe_code)]`,
//! zero external crate dependencies.

#![forbid(unsafe_code)]

extern crate alloc;

use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use core::fmt;

/// Magic header for canonical Collar hotswap state capsules (`SXCLHSW1`).
pub const CAPSULE_MAGIC: [u8; 8] = *b"SXCLHSW1";

/// Current canonical capsule wire format version.
pub const CAPSULE_VERSION: u16 = 1;

/// Domain separator for full-capsule SHA-256 integrity tags.
pub const CAPSULE_DIGEST_DOMAIN: &[u8] = b"sexos.collar.hotswap.capsule.v1";

/// Domain separator for canonical active capability-bits digest proofs.
pub const CAP_BITS_DIGEST_DOMAIN: &[u8] = b"sexos.collar.hotswap.capbits.v1";

/// Domain separator for Collar audit entries (matches `audit_ring.rs`).
pub const AUDIT_ENTRY_DOMAIN: &[u8] = b"sexos.collar.audit.v1";

/// Genesis audit hash for sequence 0 (before first recorded audit event).
pub const GENESIS_AUDIT_HASH: [u8; 32] = [0u8; 32];

/// Minimal non-privileged baseline capability bit allowed even in fail-closed
/// recovery mode (e.g., health/status reply & re-authorization handshake).
pub const BASELINE_CAP_BITS: u64 = 0x0000_0000_0000_0001;

/// Hard upper bound on preserved capability grants in one capsule.
pub const MAX_PRESERVED_GRANTS: usize = 4_096;

/// Hard upper bound on preserved `AiAgentGuard` taint marks in one capsule.
pub const MAX_PRESERVED_TAINT_MARKS: usize = 1_024;

// ---------------------------------------------------------------------------
// Pure-Rust FIPS 180-4 SHA-256 (zero external deps, +soft-float safe)
// ---------------------------------------------------------------------------

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

const SHA256_INIT: [u32; 8] = [
    0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
];

/// Streaming FIPS 180-4 SHA-256 hasher.
#[derive(Clone)]
pub struct Sha256 {
    state: [u32; 8],
    buffer: [u8; 64],
    buf_len: usize,
    total_len: u64,
}

impl Sha256 {
    pub const fn new() -> Self {
        Self {
            state: SHA256_INIT,
            buffer: [0u8; 64],
            buf_len: 0,
            total_len: 0,
        }
    }

    pub fn update(&mut self, mut data: &[u8]) {
        self.total_len = self.total_len.wrapping_add(data.len() as u64);

        if self.buf_len > 0 {
            let need = 64 - self.buf_len;
            if data.len() < need {
                self.buffer[self.buf_len..self.buf_len + data.len()].copy_from_slice(data);
                self.buf_len += data.len();
                return;
            }
            self.buffer[self.buf_len..64].copy_from_slice(&data[..need]);
            let block = self.buffer;
            self.compress(&block);
            self.buf_len = 0;
            data = &data[need..];
        }

        while data.len() >= 64 {
            let mut block = [0u8; 64];
            block.copy_from_slice(&data[..64]);
            self.compress(&block);
            data = &data[64..];
        }

        if !data.is_empty() {
            self.buffer[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    pub fn finalize(mut self) -> [u8; 32] {
        let bit_len = self.total_len.wrapping_mul(8);
        self.buffer[self.buf_len] = 0x80;
        self.buf_len += 1;

        if self.buf_len > 56 {
            for b in &mut self.buffer[self.buf_len..64] {
                *b = 0;
            }
            let block = self.buffer;
            self.compress(&block);
            self.buffer = [0u8; 64];
            self.buf_len = 0;
        } else {
            for b in &mut self.buffer[self.buf_len..56] {
                *b = 0;
            }
        }

        self.buffer[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let block = self.buffer;
        self.compress(&block);

        let mut out = [0u8; 32];
        for (i, word) in self.state.iter().enumerate() {
            out[i * 4..(i + 1) * 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
        self.state[4] = self.state[4].wrapping_add(e);
        self.state[5] = self.state[5].wrapping_add(f);
        self.state[6] = self.state[6].wrapping_add(g);
        self.state[7] = self.state[7].wrapping_add(h);
    }
}

impl Default for Sha256 {
    fn default() -> Self {
        Self::new()
    }
}

/// One-shot FIPS 180-4 SHA-256 digest.
pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hasher.finalize()
}

/// Constant-time 32-byte digest comparison.
pub fn ct_eq_32(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let mut diff = 0u8;
    for i in 0..32 {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

// ---------------------------------------------------------------------------
// Preserved State Records
// ---------------------------------------------------------------------------

/// Active least-privilege capability grant preserved across a Collar `hotswap`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PreservedCapGrant {
    /// Protection-domain identifier holding this grant.
    pub pd_id: u32,
    /// Bitmask of explicitly granted capabilities (zero means empty/inactive).
    pub cap_bits: u64,
    /// Hard expiry timestamp in monotonic milliseconds.
    pub expires_at_ms: u64,
    /// `true` if the grant was explicitly revoked before export.
    pub revoked: bool,
}

impl PreservedCapGrant {
    /// Returns `true` iff this grant is unrevoked, non-empty, and unexpired at `now_ms`.
    pub const fn is_active(&self, now_ms: u64) -> bool {
        !self.revoked && self.cap_bits != 0 && now_ms < self.expires_at_ms
    }
}

/// Monotonic `AiAgentGuard` prompt/context taint classification.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
#[repr(u8)]
pub enum TaintMarkState {
    /// Context originated solely from the authenticated human user.
    Clean = 0,
    /// Context has read files or state from the local user workspace.
    LocalWorkspace = 1,
    /// Context has ingested untrusted external data (strict monotonic ceiling).
    Tainted = 2,
}

impl TaintMarkState {
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    pub const fn from_u8(code: u8) -> Option<Self> {
        match code {
            0 => Some(Self::Clean),
            1 => Some(Self::LocalWorkspace),
            2 => Some(Self::Tainted),
            _ => None,
        }
    }

    /// Monotonic lattice join: taint can only escalate, never lower.
    pub const fn escalate(self, observed: Self) -> Self {
        if (observed as u8) > (self as u8) {
            observed
        } else {
            self
        }
    }
}

/// Per-session `AiAgentGuard` taint mark preserved across a Collar `hotswap`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PreservedTaintMark {
    /// Unique AI-agent session identifier.
    pub session_id: u64,
    /// Protection-domain identifier hosting the agent session.
    pub pd_id: u32,
    /// Monotonic taint classification for this session.
    pub taint: TaintMarkState,
    /// Monotonic millisecond timestamp when this taint level was latched.
    pub escalated_at_ms: u64,
}

/// Tamper-evident SHA-256 audit ring tip preserved across a Collar `hotswap`.
///
/// Matches `servers/collar/src/audit_ring.rs` (`sexos.collar.audit.v1`) so the
/// replacement Collar instance continues the exact hash chain with zero break.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PreservedAuditTip {
    /// Sequence number of the last recorded audit entry (`0` iff chain is empty).
    pub last_seq: u64,
    /// SHA-256 `entry_hash` of `last_seq` (`GENESIS_AUDIT_HASH` iff `last_seq == 0`).
    pub last_entry_hash: [u8; 32],
}

impl PreservedAuditTip {
    /// Empty genesis audit tip before sequence 1.
    pub const fn genesis() -> Self {
        Self {
            last_seq: 0,
            last_entry_hash: GENESIS_AUDIT_HASH,
        }
    }

    /// Validate structural consistency of the tip.
    pub fn is_well_formed(&self) -> bool {
        if self.last_seq == 0 {
            self.last_entry_hash == GENESIS_AUDIT_HASH
        } else {
            self.last_entry_hash != GENESIS_AUDIT_HASH
        }
    }

    /// Compute and advance the SHA-256 audit chain by one entry using the exact
    /// canonical `sexos.collar.audit.v1` layout.
    ///
    /// Returns `(new_seq, prev_hash, new_entry_hash)`.
    pub fn chain_next(
        &mut self,
        timestamp_secs: u64,
        app_id: u32,
        action_code: u8,
        decision_code: u8,
        detail: &[u8],
    ) -> (u64, [u8; 32], [u8; 32]) {
        let prev_hash = self.last_entry_hash;
        let next_seq = self.last_seq.saturating_add(1);
        let entry_hash = compute_audit_entry_hash(
            &prev_hash,
            next_seq,
            timestamp_secs,
            app_id,
            action_code,
            decision_code,
            detail,
        );
        self.last_seq = next_seq;
        self.last_entry_hash = entry_hash;
        (next_seq, prev_hash, entry_hash)
    }
}

/// Compute a canonical Collar audit entry SHA-256 digest (`sexos.collar.audit.v1`).
pub fn compute_audit_entry_hash(
    prev_hash: &[u8; 32],
    seq: u64,
    timestamp_secs: u64,
    app_id: u32,
    action_code: u8,
    decision_code: u8,
    detail: &[u8],
) -> [u8; 32] {
    let detail_hash = sha256(detail);
    let mut hasher = Sha256::new();
    hasher.update(AUDIT_ENTRY_DOMAIN);
    hasher.update(prev_hash);
    hasher.update(&seq.to_le_bytes());
    hasher.update(&timestamp_secs.to_le_bytes());
    hasher.update(&app_id.to_le_bytes());
    hasher.update(&[action_code, decision_code]);
    hasher.update(&detail_hash);
    hasher.finalize()
}

// ---------------------------------------------------------------------------
// Errors & Live State
// ---------------------------------------------------------------------------

/// Error raised when decoding, verifying, or hydrating a [`CollarHotswapCapsule`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HotswapError {
    /// Capsule magic bytes did not match [`CAPSULE_MAGIC`].
    InvalidMagic,
    /// Capsule wire format version is unsupported.
    UnsupportedVersion(u16),
    /// Encoded capsule byte slice ended prematurely.
    TruncatedEncoding,
    /// Encoded capsule had unexpected trailing bytes.
    TrailingBytes,
    /// Taint state byte was outside `0..=2`.
    InvalidTaintCode(u8),
    /// Boolean flag byte was outside `0..=1`.
    InvalidBoolByte(u8),
    /// Grant count exceeded [`MAX_PRESERVED_GRANTS`].
    TooManyGrants(usize),
    /// Taint mark count exceeded [`MAX_PRESERVED_TAINT_MARKS`].
    TooManyTaintMarks(usize),
    /// Full-capsule SHA-256 integrity tag did not match payload.
    CapsuleTampered,
    /// Active `cap_bits_digest` did not match the grants carried in the capsule.
    CapBitsDigestMismatch,
    /// Hydrated effective capabilities exceeded exported active capabilities.
    CapabilityInflationDetected {
        pd_id: u32,
        exported_bits: u64,
        hydrated_bits: u64,
    },
    /// Monotonic `AiAgentGuard` taint mark attempted to regress to a lower level.
    MonotonicTaintRegression {
        session_id: u64,
        prior: TaintMarkState,
        incoming: TaintMarkState,
    },
    /// Audit tip is structurally invalid or regressed sequence number.
    AuditChainBroken { last_seq: u64 },
    /// Hydrate clock was earlier than `exported_at_ms` (could resurrect expired grants).
    ClockRollback {
        exported_at_ms: u64,
        hydrate_now_ms: u64,
    },
}

impl fmt::Display for HotswapError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidMagic => write!(f, "invalid capsule magic"),
            Self::UnsupportedVersion(v) => write!(f, "unsupported capsule version {}", v),
            Self::TruncatedEncoding => write!(f, "truncated capsule encoding"),
            Self::TrailingBytes => write!(f, "trailing bytes in capsule encoding"),
            Self::InvalidTaintCode(c) => write!(f, "invalid taint code {}", c),
            Self::InvalidBoolByte(b) => write!(f, "invalid boolean byte {}", b),
            Self::TooManyGrants(n) => write!(f, "grant count {} exceeds limit", n),
            Self::TooManyTaintMarks(n) => write!(f, "taint mark count {} exceeds limit", n),
            Self::CapsuleTampered => write!(f, "capsule SHA-256 tamper detected"),
            Self::CapBitsDigestMismatch => write!(f, "cap_bits_digest mismatch"),
            Self::CapabilityInflationDetected {
                pd_id,
                exported_bits,
                hydrated_bits,
            } => write!(
                f,
                "capability inflation for pd {}: exported=0x{:x} hydrated=0x{:x}",
                pd_id, exported_bits, hydrated_bits
            ),
            Self::MonotonicTaintRegression {
                session_id,
                prior,
                incoming,
            } => write!(
                f,
                "monotonic taint regression for session {}: {:?} -> {:?}",
                session_id, prior, incoming
            ),
            Self::AuditChainBroken { last_seq } => {
                write!(f, "broken audit chain tip at seq {}", last_seq)
            }
            Self::ClockRollback {
                exported_at_ms,
                hydrate_now_ms,
            } => write!(
                f,
                "clock rollback across hotswap: exported={} hydrate={}",
                exported_at_ms, hydrate_now_ms
            ),
        }
    }
}

/// Live Collar policy-server security state exported before and hydrated after
/// a zero-drop `hotswap`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CollarLiveState {
    pub grants: Vec<PreservedCapGrant>,
    pub taint_marks: Vec<PreservedTaintMark>,
    pub audit_tip: PreservedAuditTip,
    /// When `true`, all non-baseline capability requests are denied fail-closed
    /// until an operator explicitly re-authorizes the policy server.
    pub fail_closed: bool,
    /// Monotonic hotswap generation counter.
    pub generation: u64,
}

impl CollarLiveState {
    /// Construct a fresh, empty Collar live state (normal mode, genesis audit tip).
    pub const fn new() -> Self {
        Self {
            grants: Vec::new(),
            taint_marks: Vec::new(),
            audit_tip: PreservedAuditTip::genesis(),
            fail_closed: false,
            generation: 0,
        }
    }

    /// Construct a fail-closed default state with zero active grants.
    pub const fn fail_closed_default() -> Self {
        Self {
            grants: Vec::new(),
            taint_marks: Vec::new(),
            audit_tip: PreservedAuditTip::genesis(),
            fail_closed: true,
            generation: 0,
        }
    }

    /// Record a least-privilege capability grant for `pd_id`.
    pub fn grant_cap(&mut self, pd_id: u32, cap_bits: u64, expires_at_ms: u64) {
        self.grants.push(PreservedCapGrant {
            pd_id,
            cap_bits,
            expires_at_ms,
            revoked: false,
        });
    }

    /// Mark all grants belonging to `pd_id` as revoked.
    pub fn revoke_pd(&mut self, pd_id: u32) {
        for grant in &mut self.grants {
            if grant.pd_id == pd_id {
                grant.revoked = true;
            }
        }
    }

    /// Monotonically record or escalate an `AiAgentGuard` taint mark for `session_id`.
    /// Never lowers an existing taint mark.
    pub fn escalate_taint(
        &mut self,
        session_id: u64,
        pd_id: u32,
        observed: TaintMarkState,
        now_ms: u64,
    ) -> TaintMarkState {
        if let Some(existing) = self
            .taint_marks
            .iter_mut()
            .find(|m| m.session_id == session_id)
        {
            let next = existing.taint.escalate(observed);
            if next != existing.taint {
                existing.taint = next;
                existing.escalated_at_ms = now_ms;
            }
            existing.taint
        } else {
            self.taint_marks.push(PreservedTaintMark {
                session_id,
                pd_id,
                taint: observed,
                escalated_at_ms: now_ms,
            });
            observed
        }
    }

    /// Query the current taint classification for `session_id`.
    pub fn taint_of(&self, session_id: u64) -> TaintMarkState {
        self.taint_marks
            .iter()
            .find(|m| m.session_id == session_id)
            .map(|m| m.taint)
            .unwrap_or(TaintMarkState::Clean)
    }

    /// Compute the effective active capability bitmask for `pd_id` at `now_ms`.
    /// Always returns `0` when in fail-closed mode.
    pub fn effective_cap_bits(&self, pd_id: u32, now_ms: u64) -> u64 {
        if self.fail_closed {
            return 0;
        }
        let mut bits = 0u64;
        for grant in &self.grants {
            if grant.pd_id == pd_id && grant.is_active(now_ms) {
                bits |= grant.cap_bits;
            }
        }
        bits
    }

    /// Evaluate whether `pd_id` is authorized for `requested_cap_bits` at `now_ms`.
    ///
    /// In fail-closed mode (`self.fail_closed == true`), ALL non-baseline
    /// requests are strictly denied until [`Self::reauthorize`] is called.
    pub fn check_request(&self, pd_id: u32, requested_cap_bits: u64, now_ms: u64) -> bool {
        if requested_cap_bits == 0 {
            return false;
        }
        if self.fail_closed {
            return (requested_cap_bits & !BASELINE_CAP_BITS) == 0;
        }
        let effective = self.effective_cap_bits(pd_id, now_ms);
        (effective & requested_cap_bits) == requested_cap_bits
    }

    /// Exit fail-closed mode after explicit operator re-authorization.
    pub fn reauthorize(&mut self) {
        self.fail_closed = false;
    }

    /// Append a hash-chained audit event continuing directly from `self.audit_tip`.
    ///
    /// Returns `(new_seq, prev_hash, new_entry_hash)`.
    pub fn append_audit_event(
        &mut self,
        timestamp_secs: u64,
        app_id: u32,
        action_code: u8,
        decision_code: u8,
        detail: &[u8],
    ) -> (u64, [u8; 32], [u8; 32]) {
        self.audit_tip
            .chain_next(timestamp_secs, app_id, action_code, decision_code, detail)
    }

    /// Compute the canonical SHA-256 digest over all active `(pd_id, effective_cap_bits)`
    /// pairs at `now_ms`.
    pub fn compute_active_cap_bits_digest(&self, now_ms: u64) -> [u8; 32] {
        compute_cap_bits_digest(&self.grants, now_ms)
    }
}

impl Default for CollarLiveState {
    fn default() -> Self {
        Self::new()
    }
}

/// Build the canonical sorted map of active `pd_id -> OR(cap_bits)` at `now_ms`.
pub fn active_cap_bits_map(grants: &[PreservedCapGrant], now_ms: u64) -> BTreeMap<u32, u64> {
    let mut map = BTreeMap::new();
    for grant in grants {
        if grant.is_active(now_ms) {
            let entry = map.entry(grant.pd_id).or_insert(0u64);
            *entry |= grant.cap_bits;
        }
    }
    map
}

/// Compute the canonical SHA-256 digest committing to all active capability
/// bits per PD at `now_ms`.
pub fn compute_cap_bits_digest(grants: &[PreservedCapGrant], now_ms: u64) -> [u8; 32] {
    let map = active_cap_bits_map(grants, now_ms);
    let mut hasher = Sha256::new();
    hasher.update(CAP_BITS_DIGEST_DOMAIN);
    hasher.update(&(map.len() as u64).to_le_bytes());
    for (pd_id, bits) in map {
        hasher.update(&pd_id.to_le_bytes());
        hasher.update(&bits.to_le_bytes());
    }
    hasher.finalize()
}

// ---------------------------------------------------------------------------
// CollarHotswapCapsule
// ---------------------------------------------------------------------------

/// Tamper-evident, self-verifying state capsule transferred across a live
/// Collar policy-server `hotswap`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CollarHotswapCapsule {
    pub magic: [u8; 8],
    pub version: u16,
    pub generation: u64,
    pub exported_at_ms: u64,
    pub grants: Vec<PreservedCapGrant>,
    pub taint_marks: Vec<PreservedTaintMark>,
    pub audit_tip: PreservedAuditTip,
    /// SHA-256 digest over canonical active `cap_bits` per PD at `exported_at_ms`.
    pub cap_bits_digest: [u8; 32],
    /// SHA-256 integrity digest committing to every field above.
    pub capsule_sha256: [u8; 32],
}

impl CollarHotswapCapsule {
    /// Recompute the canonical SHA-256 digest over all capsule fields excluding `capsule_sha256`.
    pub fn compute_capsule_sha256(&self) -> [u8; 32] {
        let mut hasher = Sha256::new();
        hasher.update(CAPSULE_DIGEST_DOMAIN);
        hasher.update(&self.magic);
        hasher.update(&self.version.to_le_bytes());
        hasher.update(&self.generation.to_le_bytes());
        hasher.update(&self.exported_at_ms.to_le_bytes());

        hasher.update(&(self.grants.len() as u32).to_le_bytes());
        for g in &self.grants {
            hasher.update(&g.pd_id.to_le_bytes());
            hasher.update(&g.cap_bits.to_le_bytes());
            hasher.update(&g.expires_at_ms.to_le_bytes());
            hasher.update(&[u8::from(g.revoked)]);
        }

        hasher.update(&(self.taint_marks.len() as u32).to_le_bytes());
        for t in &self.taint_marks {
            hasher.update(&t.session_id.to_le_bytes());
            hasher.update(&t.pd_id.to_le_bytes());
            hasher.update(&[t.taint.as_u8()]);
            hasher.update(&t.escalated_at_ms.to_le_bytes());
        }

        hasher.update(&self.audit_tip.last_seq.to_le_bytes());
        hasher.update(&self.audit_tip.last_entry_hash);
        hasher.update(&self.cap_bits_digest);
        hasher.finalize()
    }

    /// Verify magic, version, bounds, audit-tip well-formedness, `cap_bits_digest`,
    /// and full-capsule SHA-256 integrity tag.
    pub fn verify_integrity(&self) -> Result<(), HotswapError> {
        if self.magic != CAPSULE_MAGIC {
            return Err(HotswapError::InvalidMagic);
        }
        if self.version != CAPSULE_VERSION {
            return Err(HotswapError::UnsupportedVersion(self.version));
        }
        if self.grants.len() > MAX_PRESERVED_GRANTS {
            return Err(HotswapError::TooManyGrants(self.grants.len()));
        }
        if self.taint_marks.len() > MAX_PRESERVED_TAINT_MARKS {
            return Err(HotswapError::TooManyTaintMarks(self.taint_marks.len()));
        }
        if !self.audit_tip.is_well_formed() {
            return Err(HotswapError::AuditChainBroken {
                last_seq: self.audit_tip.last_seq,
            });
        }
        let expected_sha = self.compute_capsule_sha256();
        if !ct_eq_32(&expected_sha, &self.capsule_sha256) {
            return Err(HotswapError::CapsuleTampered);
        }
        let expected_cap_digest = compute_cap_bits_digest(&self.grants, self.exported_at_ms);
        if !ct_eq_32(&expected_cap_digest, &self.cap_bits_digest) {
            return Err(HotswapError::CapBitsDigestMismatch);
        }
        Ok(())
    }

    /// Serialize this capsule into its canonical little-endian binary wire format.
    pub fn to_bytes(&self) -> Vec<u8> {
        // Header: 8 + 2 + 8 + 8 = 26
        // Counts: 4 + 4 = 8
        // Grants: 21 bytes each (4 + 8 + 8 + 1)
        // Taints: 21 bytes each (8 + 4 + 1 + 8)
        // AuditTip: 8 + 32 = 40
        // Digests: 32 + 32 = 64
        let cap = 26 + 8 + self.grants.len() * 21 + self.taint_marks.len() * 21 + 40 + 64;
        let mut out = Vec::with_capacity(cap);
        out.extend_from_slice(&self.magic);
        out.extend_from_slice(&self.version.to_le_bytes());
        out.extend_from_slice(&self.generation.to_le_bytes());
        out.extend_from_slice(&self.exported_at_ms.to_le_bytes());

        out.extend_from_slice(&(self.grants.len() as u32).to_le_bytes());
        for g in &self.grants {
            out.extend_from_slice(&g.pd_id.to_le_bytes());
            out.extend_from_slice(&g.cap_bits.to_le_bytes());
            out.extend_from_slice(&g.expires_at_ms.to_le_bytes());
            out.push(u8::from(g.revoked));
        }

        out.extend_from_slice(&(self.taint_marks.len() as u32).to_le_bytes());
        for t in &self.taint_marks {
            out.extend_from_slice(&t.session_id.to_le_bytes());
            out.extend_from_slice(&t.pd_id.to_le_bytes());
            out.push(t.taint.as_u8());
            out.extend_from_slice(&t.escalated_at_ms.to_le_bytes());
        }

        out.extend_from_slice(&self.audit_tip.last_seq.to_le_bytes());
        out.extend_from_slice(&self.audit_tip.last_entry_hash);
        out.extend_from_slice(&self.cap_bits_digest);
        out.extend_from_slice(&self.capsule_sha256);
        out
    }

    /// Decode a capsule from its canonical binary wire format.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, HotswapError> {
        let mut cur = ByteCursor::new(bytes);

        let magic = cur.read_exact_8()?;
        if magic != CAPSULE_MAGIC {
            return Err(HotswapError::InvalidMagic);
        }
        let version = cur.read_u16_le()?;
        if version != CAPSULE_VERSION {
            return Err(HotswapError::UnsupportedVersion(version));
        }
        let generation = cur.read_u64_le()?;
        let exported_at_ms = cur.read_u64_le()?;

        let grant_count = cur.read_u32_le()? as usize;
        if grant_count > MAX_PRESERVED_GRANTS {
            return Err(HotswapError::TooManyGrants(grant_count));
        }
        let mut grants = Vec::with_capacity(grant_count);
        for _ in 0..grant_count {
            let pd_id = cur.read_u32_le()?;
            let cap_bits = cur.read_u64_le()?;
            let expires_at_ms = cur.read_u64_le()?;
            let revoked_byte = cur.read_u8()?;
            let revoked = match revoked_byte {
                0 => false,
                1 => true,
                other => return Err(HotswapError::InvalidBoolByte(other)),
            };
            grants.push(PreservedCapGrant {
                pd_id,
                cap_bits,
                expires_at_ms,
                revoked,
            });
        }

        let taint_count = cur.read_u32_le()? as usize;
        if taint_count > MAX_PRESERVED_TAINT_MARKS {
            return Err(HotswapError::TooManyTaintMarks(taint_count));
        }
        let mut taint_marks = Vec::with_capacity(taint_count);
        for _ in 0..taint_count {
            let session_id = cur.read_u64_le()?;
            let pd_id = cur.read_u32_le()?;
            let taint_byte = cur.read_u8()?;
            let taint =
                TaintMarkState::from_u8(taint_byte).ok_or(HotswapError::InvalidTaintCode(taint_byte))?;
            let escalated_at_ms = cur.read_u64_le()?;
            taint_marks.push(PreservedTaintMark {
                session_id,
                pd_id,
                taint,
                escalated_at_ms,
            });
        }

        let last_seq = cur.read_u64_le()?;
        let last_entry_hash = cur.read_exact_32()?;
        let cap_bits_digest = cur.read_exact_32()?;
        let capsule_sha256 = cur.read_exact_32()?;

        if !cur.is_empty() {
            return Err(HotswapError::TrailingBytes);
        }

        Ok(Self {
            magic,
            version,
            generation,
            exported_at_ms,
            grants,
            taint_marks,
            audit_tip: PreservedAuditTip {
                last_seq,
                last_entry_hash,
            },
            cap_bits_digest,
            capsule_sha256,
        })
    }
}

/// Outcome of hydrating a [`CollarHotswapCapsule`].
///
/// Always carries a usable [`CollarLiveState`]: on any integrity, tamper, or
/// invariant violation, `fail_closed_triggered` is `true`, `error` is `Some(_)`,
/// and `state` is locked into fail-closed mode denying all non-baseline requests.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HydrateReport {
    pub state: CollarLiveState,
    pub restored_grants: usize,
    pub pruned_grants: usize,
    pub restored_taint_marks: usize,
    pub cap_bits_digest_matched: bool,
    pub fail_closed_triggered: bool,
    pub error: Option<HotswapError>,
}

// ---------------------------------------------------------------------------
// Export & Hydrate API
// ---------------------------------------------------------------------------

/// Export live Collar security state into a tamper-evident [`CollarHotswapCapsule`].
///
/// Canonicalizes taint marks monotonically (if duplicate session entries exist,
/// keeps the highest taint level), computes the active `cap_bits_digest` at
/// `now_ms`, increments the generation counter, and seals the capsule with
/// FIPS 180-4 SHA-256.
pub fn export_collar_state(live: &CollarLiveState, now_ms: u64) -> CollarHotswapCapsule {
    // Deduplicate taint marks monotonically by session_id so the highest mark wins.
    let mut taint_map: BTreeMap<u64, PreservedTaintMark> = BTreeMap::new();
    for mark in &live.taint_marks {
        taint_map
            .entry(mark.session_id)
            .and_modify(|existing| {
                let escalated = existing.taint.escalate(mark.taint);
                if escalated != existing.taint {
                    existing.taint = escalated;
                    existing.escalated_at_ms = mark.escalated_at_ms;
                }
            })
            .or_insert(*mark);
    }
    let taint_marks: Vec<PreservedTaintMark> = taint_map.into_values().collect();
    let cap_bits_digest = compute_cap_bits_digest(&live.grants, now_ms);

    let mut capsule = CollarHotswapCapsule {
        magic: CAPSULE_MAGIC,
        version: CAPSULE_VERSION,
        generation: live.generation.saturating_add(1),
        exported_at_ms: now_ms,
        grants: live.grants.clone(),
        taint_marks,
        audit_tip: live.audit_tip,
        cap_bits_digest,
        capsule_sha256: [0u8; 32],
    };
    capsule.capsule_sha256 = capsule.compute_capsule_sha256();
    capsule
}

/// Hydrate a new Collar instance from a [`CollarHotswapCapsule`] at `now_ms`.
///
/// Enforces:
/// 1. Full-capsule SHA-256 integrity and `cap_bits_digest` verification.
/// 2. Non-decreasing monotonic clock (`now_ms >= capsule.exported_at_ms`).
/// 3. Automatic pruning of expired and revoked capability grants.
/// 4. **Zero-Capability-Inflation Proof**: no PD may hold any capability bit
///    after hydration that was not active at export time.
/// 5. **Monotonic Taint Preservation**: taint marks can only escalate, never lower.
/// 6. **Unbroken SHA-256 Audit Chain**: preserves `last_seq` and `last_entry_hash`.
/// 7. **Fail-Closed Default**: any failure locks the returned state into
///    `fail_closed = true` with zero active grants until re-authorized.
pub fn hydrate_collar_state(capsule: &CollarHotswapCapsule, now_ms: u64) -> HydrateReport {
    hydrate_collar_state_with_prior(capsule, now_ms, &[])
}

/// Hydrate a [`CollarHotswapCapsule`] while also checking against supervisor-pinned
/// `prior_taints` to guarantee no `Tainted` session can ever be lowered to `Clean`.
pub fn hydrate_collar_state_with_prior(
    capsule: &CollarHotswapCapsule,
    now_ms: u64,
    prior_taints: &[PreservedTaintMark],
) -> HydrateReport {
    if let Err(err) = capsule.verify_integrity() {
        return fail_closed_report(err, prior_taints);
    }

    if now_ms < capsule.exported_at_ms {
        return fail_closed_report(
            HotswapError::ClockRollback {
                exported_at_ms: capsule.exported_at_ms,
                hydrate_now_ms: now_ms,
            },
            prior_taints,
        );
    }

    // Exported active capability map (verified against capsule.cap_bits_digest).
    let exported_active = active_cap_bits_map(&capsule.grants, capsule.exported_at_ms);

    // Prune expired and revoked grants at hydrate timestamp `now_ms`.
    let mut restored_grants = Vec::new();
    let mut pruned_grants = 0usize;
    for grant in &capsule.grants {
        if grant.is_active(now_ms) {
            restored_grants.push(*grant);
        } else {
            pruned_grants = pruned_grants.saturating_add(1);
        }
    }

    // Zero-Capability-Inflation Proof: every hydrated PD's effective bits must
    // be a strict subset of its exported active bits.
    let hydrated_active = active_cap_bits_map(&restored_grants, now_ms);
    for (&pd_id, &hydrated_bits) in &hydrated_active {
        let exported_bits = exported_active.get(&pd_id).copied().unwrap_or(0);
        if (hydrated_bits & !exported_bits) != 0 {
            return fail_closed_report(
                HotswapError::CapabilityInflationDetected {
                    pd_id,
                    exported_bits,
                    hydrated_bits,
                },
                prior_taints,
            );
        }
    }

    // Check whether post-hydrate cap_bits_digest matches export digest (exact match
    // whenever no active grant expired during the swap window).
    let post_digest = compute_cap_bits_digest(&restored_grants, now_ms);
    let cap_bits_digest_matched = ct_eq_32(&post_digest, &capsule.cap_bits_digest);

    // Monotonic taint merge: seed with prior supervisor-pinned taint marks, then
    // merge capsule marks using `TaintMarkState::escalate`. A `Tainted` mark
    // NEVER lowers to `Clean` or `LocalWorkspace`.
    let mut taint_map: BTreeMap<u64, PreservedTaintMark> = BTreeMap::new();
    for prior in prior_taints {
        taint_map
            .entry(prior.session_id)
            .and_modify(|existing| {
                existing.taint = existing.taint.escalate(prior.taint);
            })
            .or_insert(*prior);
    }
    for incoming in &capsule.taint_marks {
        taint_map
            .entry(incoming.session_id)
            .and_modify(|existing| {
                let escalated = existing.taint.escalate(incoming.taint);
                if escalated != existing.taint {
                    existing.taint = escalated;
                    existing.escalated_at_ms = incoming.escalated_at_ms;
                }
            })
            .or_insert(*incoming);
    }
    let restored_taints: Vec<PreservedTaintMark> = taint_map.into_values().collect();
    let restored_taint_marks = restored_taints.len();
    let restored_grant_count = restored_grants.len();

    HydrateReport {
        state: CollarLiveState {
            grants: restored_grants,
            taint_marks: restored_taints,
            audit_tip: capsule.audit_tip,
            fail_closed: false,
            generation: capsule.generation,
        },
        restored_grants: restored_grant_count,
        pruned_grants,
        restored_taint_marks,
        cap_bits_digest_matched,
        fail_closed_triggered: false,
        error: None,
    }
}

/// Decode a raw capsule byte slice and hydrate it, entering fail-closed mode on
/// any decode, tamper, or invariant error.
pub fn hydrate_collar_bytes(
    bytes: &[u8],
    now_ms: u64,
    prior_taints: &[PreservedTaintMark],
) -> HydrateReport {
    match CollarHotswapCapsule::from_bytes(bytes) {
        Ok(capsule) => hydrate_collar_state_with_prior(&capsule, now_ms, prior_taints),
        Err(err) => fail_closed_report(err, prior_taints),
    }
}

/// Explicitly verify that an incoming capsule does not attempt to inflate any
/// PD's capabilities relative to a reference `exported_cap_bits_digest` and
/// reference active grant map.
pub fn verify_zero_capability_inflation(
    exported_grants: &[PreservedCapGrant],
    exported_at_ms: u64,
    hydrated_state: &CollarLiveState,
    hydrate_now_ms: u64,
) -> Result<(), HotswapError> {
    let exported_map = active_cap_bits_map(exported_grants, exported_at_ms);
    let hydrated_map = active_cap_bits_map(&hydrated_state.grants, hydrate_now_ms);
    for (&pd_id, &hydrated_bits) in &hydrated_map {
        let exported_bits = exported_map.get(&pd_id).copied().unwrap_or(0);
        if (hydrated_bits & !exported_bits) != 0 {
            return Err(HotswapError::CapabilityInflationDetected {
                pd_id,
                exported_bits,
                hydrated_bits,
            });
        }
    }
    Ok(())
}

fn fail_closed_report(err: HotswapError, prior_taints: &[PreservedTaintMark]) -> HydrateReport {
    let mut state = CollarLiveState::fail_closed_default();
    for mark in prior_taints {
        state.escalate_taint(mark.session_id, mark.pd_id, mark.taint, mark.escalated_at_ms);
    }
    let restored_taint_marks = state.taint_marks.len();
    HydrateReport {
        state,
        restored_grants: 0,
        pruned_grants: 0,
        restored_taint_marks,
        cap_bits_digest_matched: false,
        fail_closed_triggered: true,
        error: Some(err),
    }
}

// ---------------------------------------------------------------------------
// Internal Byte Cursor (bounds-checked, zero unsafe)
// ---------------------------------------------------------------------------

struct ByteCursor<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> ByteCursor<'a> {
    const fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    const fn is_empty(&self) -> bool {
        self.pos >= self.buf.len()
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], HotswapError> {
        let end = self
            .pos
            .checked_add(n)
            .ok_or(HotswapError::TruncatedEncoding)?;
        if end > self.buf.len() {
            return Err(HotswapError::TruncatedEncoding);
        }
        let slice = &self.buf[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn read_u8(&mut self) -> Result<u8, HotswapError> {
        Ok(self.take(1)?[0])
    }

    fn read_u16_le(&mut self) -> Result<u16, HotswapError> {
        let s = self.take(2)?;
        Ok(u16::from_le_bytes([s[0], s[1]]))
    }

    fn read_u32_le(&mut self) -> Result<u32, HotswapError> {
        let s = self.take(4)?;
        Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    }

    fn read_u64_le(&mut self) -> Result<u64, HotswapError> {
        let s = self.take(8)?;
        Ok(u64::from_le_bytes([
            s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
        ]))
    }

    fn read_exact_8(&mut self) -> Result<[u8; 8], HotswapError> {
        let s = self.take(8)?;
        let mut out = [0u8; 8];
        out.copy_from_slice(s);
        Ok(out)
    }

    fn read_exact_32(&mut self) -> Result<[u8; 32], HotswapError> {
        let s = self.take(32)?;
        let mut out = [0u8; 32];
        out.copy_from_slice(s);
        Ok(out)
    }
}

// ---------------------------------------------------------------------------
// Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    const CAP_FS_READ: u64 = 1 << 1;
    const CAP_FS_WRITE: u64 = 1 << 2;
    const CAP_NET_EGRESS: u64 = 1 << 3;
    const CAP_CAMERA: u64 = 1 << 4;

    fn sample_live_state() -> CollarLiveState {
        let mut live = CollarLiveState::new();
        // Active grant for PD 10 (expires at 50_000 ms)
        live.grant_cap(10, CAP_FS_READ | CAP_FS_WRITE, 50_000);
        // Active grant for PD 20 (expires at 12_000 ms — will expire if hydrated at 15_000 ms)
        live.grant_cap(20, CAP_NET_EGRESS, 12_000);
        // Already expired grant for PD 30 at export time (10_000 ms)
        live.grant_cap(30, CAP_CAMERA, 9_500);
        // Explicitly revoked grant for PD 40
        live.grant_cap(40, CAP_FS_WRITE | CAP_NET_EGRESS, 90_000);
        live.revoke_pd(40);

        // Taint marks
        live.escalate_taint(1001, 10, TaintMarkState::Clean, 1_000);
        live.escalate_taint(1002, 20, TaintMarkState::LocalWorkspace, 2_000);
        live.escalate_taint(1003, 30, TaintMarkState::Tainted, 3_000);

        // Build 3-entry SHA-256 hash-chained audit ring tip
        live.append_audit_event(10, 10, 7, 1, b"profile_register:10:silk-notes");
        live.append_audit_event(11, 10, 1, 1, b"fs:read:/home/user/notes.md:Allow");
        live.append_audit_event(12, 40, 5, 3, b"lease_revoke:pd=40");
        live
    }

    #[test]
    fn test_01_active_grant_preservation_and_expired_revoked_pruning() {
        let live = sample_live_state();
        let capsule = export_collar_state(&live, 10_000);
        assert_eq!(capsule.generation, 1);
        assert_eq!(capsule.verify_integrity(), Ok(()));

        // Hydrate at 15_000 ms:
        // - PD 10 (expires 50_000) MUST remain active
        // - PD 20 (expires 12_000) MUST be pruned (expired during swap)
        // - PD 30 (expires 9_500) MUST be pruned (expired before export)
        // - PD 40 (revoked) MUST be pruned
        let report = hydrate_collar_state(&capsule, 15_000);
        assert!(!report.fail_closed_triggered);
        assert_eq!(report.error, None);
        assert_eq!(report.restored_grants, 1);
        assert_eq!(report.pruned_grants, 3);
        assert!(!report.state.fail_closed);

        assert!(report
            .state
            .check_request(10, CAP_FS_READ | CAP_FS_WRITE, 15_000));
        assert!(!report.state.check_request(10, CAP_NET_EGRESS, 15_000));
        assert!(!report.state.check_request(20, CAP_NET_EGRESS, 15_000));
        assert!(!report.state.check_request(30, CAP_CAMERA, 15_000));
        assert!(!report.state.check_request(40, CAP_FS_WRITE, 15_000));
    }

    #[test]
    fn test_02_zero_capability_inflation_digest_match_and_inflation_rejection() {
        let live = sample_live_state();
        let capsule = export_collar_state(&live, 10_000);

        // Hydrate within active window (10_500 ms): PD 10 and PD 20 remain active,
        // exact cap_bits_digest matches export digest.
        let report = hydrate_collar_state(&capsule, 10_500);
        assert!(!report.fail_closed_triggered);
        assert!(report.cap_bits_digest_matched);
        assert_eq!(
            verify_zero_capability_inflation(&live.grants, 10_000, &report.state, 10_500),
            Ok(())
        );

        // Simulate capability inflation attempt: mutate a hydrated state to grant
        // PD 10 an extra CAP_CAMERA bit that was never exported.
        let mut inflated = report.state.clone();
        inflated.grant_cap(10, CAP_CAMERA, 60_000);
        let err = verify_zero_capability_inflation(&live.grants, 10_000, &inflated, 10_500);
        assert_eq!(
            err,
            Err(HotswapError::CapabilityInflationDetected {
                pd_id: 10,
                exported_bits: CAP_FS_READ | CAP_FS_WRITE,
                hydrated_bits: CAP_FS_READ | CAP_FS_WRITE | CAP_CAMERA,
            })
        );

        // Also verify capsule-level cap_bits_digest mismatch triggers fail-closed
        // even if someone re-signs capsule_sha256 after inflating a grant without
        // matching the committed cap_bits_digest.
        let mut forged = capsule.clone();
        forged.grants[0].cap_bits |= CAP_CAMERA;
        forged.capsule_sha256 = forged.compute_capsule_sha256();
        let forged_report = hydrate_collar_state(&forged, 10_500);
        assert!(forged_report.fail_closed_triggered);
        assert_eq!(forged_report.error, Some(HotswapError::CapBitsDigestMismatch));
        assert!(forged_report.state.fail_closed);
        assert!(!forged_report.state.check_request(10, CAP_FS_READ, 10_500));
    }

    #[test]
    fn test_03_monotonic_taint_preservation_never_lowers_tainted_to_clean() {
        let mut live = sample_live_state();
        // Attempting to lower session 1003 from Tainted -> Clean in live state must stay Tainted.
        let after_lower = live.escalate_taint(1003, 30, TaintMarkState::Clean, 4_000);
        assert_eq!(after_lower, TaintMarkState::Tainted);

        let capsule = export_collar_state(&live, 10_000);
        let report = hydrate_collar_state(&capsule, 10_500);
        assert!(!report.fail_closed_triggered);
        assert_eq!(report.restored_taint_marks, 3);
        assert_eq!(report.state.taint_of(1001), TaintMarkState::Clean);
        assert_eq!(report.state.taint_of(1002), TaintMarkState::LocalWorkspace);
        assert_eq!(report.state.taint_of(1003), TaintMarkState::Tainted);

        // Now simulate a stale capsule that claims session 1003 is Clean while
        // supervisor-pinned prior taint marks record session 1003 as Tainted.
        let mut stale_live = CollarLiveState::new();
        stale_live.escalate_taint(1003, 30, TaintMarkState::Clean, 5_000);
        let stale_capsule = export_collar_state(&stale_live, 10_000);
        let prior = [PreservedTaintMark {
            session_id: 1003,
            pd_id: 30,
            taint: TaintMarkState::Tainted,
            escalated_at_ms: 3_000,
        }];
        let merged = hydrate_collar_state_with_prior(&stale_capsule, 10_500, &prior);
        assert!(!merged.fail_closed_triggered);
        assert_eq!(merged.state.taint_of(1003), TaintMarkState::Tainted);
    }

    #[test]
    fn test_04_unbroken_sha256_audit_chain_continuity_across_hotswap() {
        let mut live = sample_live_state();
        let pre_swap_seq = live.audit_tip.last_seq;
        let pre_swap_hash = live.audit_tip.last_entry_hash;
        assert_eq!(pre_swap_seq, 3);
        assert_ne!(pre_swap_hash, GENESIS_AUDIT_HASH);

        // Compute what entry #4 SHOULD look like if there had been no hotswap at all.
        let mut reference_no_swap = live.clone();
        let (ref_seq, ref_prev, ref_hash) = reference_no_swap.append_audit_event(
            20,
            10,
            2,
            1,
            b"net:meet.sexos.org:443:Allow",
        );

        // Export -> binary wire encode -> decode -> hydrate -> append entry #4.
        let wire = export_collar_state(&live, 10_000).to_bytes();
        let mut report = hydrate_collar_bytes(&wire, 10_500, &[]);
        assert!(!report.fail_closed_triggered);
        assert_eq!(report.state.audit_tip.last_seq, pre_swap_seq);
        assert_eq!(report.state.audit_tip.last_entry_hash, pre_swap_hash);

        let (swap_seq, swap_prev, swap_hash) = report.state.append_audit_event(
            20,
            10,
            2,
            1,
            b"net:meet.sexos.org:443:Allow",
        );

        assert_eq!(swap_seq, 4);
        assert_eq!(swap_prev, pre_swap_hash);
        assert_eq!(swap_seq, ref_seq);
        assert_eq!(swap_prev, ref_prev);
        assert_eq!(swap_hash, ref_hash);

        // Also ensure pre-swap live state wasn't mutated
        assert_eq!(live.audit_tip.last_seq, 3);
        live.append_audit_event(20, 10, 2, 1, b"net:meet.sexos.org:443:Allow");
        assert_eq!(live.audit_tip.last_entry_hash, swap_hash);
    }

    #[test]
    fn test_05_corrupt_capsule_triggers_fail_closed_denying_non_baseline_until_reauthorized() {
        let live = sample_live_state();
        let wire = export_collar_state(&live, 10_000).to_bytes();

        // Truncate the wire payload to simulate a torn/corrupt hotswap handoff
        let truncated = &wire[..wire.len() - 17];
        let prior = [PreservedTaintMark {
            session_id: 1003,
            pd_id: 30,
            taint: TaintMarkState::Tainted,
            escalated_at_ms: 3_000,
        }];
        let mut report = hydrate_collar_bytes(truncated, 10_500, &prior);

        assert!(report.fail_closed_triggered);
        assert_eq!(report.error, Some(HotswapError::TruncatedEncoding));
        assert!(report.state.fail_closed);
        assert_eq!(report.restored_grants, 0);

        // Non-baseline requests MUST be denied fail-closed
        assert!(!report.state.check_request(10, CAP_FS_READ, 10_500));
        assert!(!report
            .state
            .check_request(10, BASELINE_CAP_BITS | CAP_FS_READ, 10_500));
        // Baseline-only request remains permitted for recovery/re-authorization
        assert!(report.state.check_request(10, BASELINE_CAP_BITS, 10_500));
        // Even in fail-closed mode, prior Tainted marks stay preserved
        assert_eq!(report.state.taint_of(1003), TaintMarkState::Tainted);

        // Explicit re-authorization clears fail_closed, still with zero stale grants
        report.state.reauthorize();
        assert!(!report.state.fail_closed);
        assert!(!report.state.check_request(10, CAP_FS_READ, 10_500));
        report.state.grant_cap(10, CAP_FS_READ, 50_000);
        assert!(report.state.check_request(10, CAP_FS_READ, 10_500));
    }

    #[test]
    fn test_06_single_bit_sha256_tamper_refused_across_payload() {
        let live = sample_live_state();
        let mut wire = export_collar_state(&live, 10_000).to_bytes();

        // Flip 1 bit inside the serialized grant payload (after 26-byte header + 4-byte count)
        wire[32] ^= 0x01;
        let report = hydrate_collar_bytes(&wire, 10_500, &[]);
        assert!(report.fail_closed_triggered);
        assert_eq!(report.error, Some(HotswapError::CapsuleTampered));
        assert!(report.state.fail_closed);

        // Flip 1 bit inside the trailing SHA-256 tag itself
        let mut wire2 = export_collar_state(&live, 10_000).to_bytes();
        let last = wire2.len() - 1;
        wire2[last] ^= 0x80;
        let report2 = hydrate_collar_bytes(&wire2, 10_500, &[]);
        assert!(report2.fail_closed_triggered);
        assert_eq!(report2.error, Some(HotswapError::CapsuleTampered));
    }

    #[test]
    fn test_07_clock_rollback_refused_to_prevent_expired_grant_resurrection() {
        let live = sample_live_state();
        // Export at 10_000 ms (PD 30 expired at 9_500 ms).
        let capsule = export_collar_state(&live, 10_000);

        // Attempt to hydrate with a rolled-back clock (9_000 ms) that would have
        // resurrected PD 30's expired grant. Must fail closed!
        let report = hydrate_collar_state(&capsule, 9_000);
        assert!(report.fail_closed_triggered);
        assert_eq!(
            report.error,
            Some(HotswapError::ClockRollback {
                exported_at_ms: 10_000,
                hydrate_now_ms: 9_000,
            })
        );
        assert!(report.state.fail_closed);
        assert!(!report.state.check_request(30, CAP_CAMERA, 9_000));
    }

    #[test]
    fn test_08_wire_roundtrip_invalid_magic_version_and_broken_audit_tip_rejected() {
        let live = sample_live_state();
        let capsule = export_collar_state(&live, 10_000);
        let wire = capsule.to_bytes();
        let decoded = CollarHotswapCapsule::from_bytes(&wire).unwrap();
        assert_eq!(decoded, capsule);

        // Invalid magic
        let mut bad_magic = wire.clone();
        bad_magic[0] ^= 0xFF;
        let r_magic = hydrate_collar_bytes(&bad_magic, 10_500, &[]);
        assert!(r_magic.fail_closed_triggered);
        assert_eq!(r_magic.error, Some(HotswapError::InvalidMagic));

        // Unsupported version
        let mut bad_ver = wire.clone();
        bad_ver[8] = 99;
        bad_ver[9] = 0;
        let r_ver = hydrate_collar_bytes(&bad_ver, 10_500, &[]);
        assert!(r_ver.fail_closed_triggered);
        assert_eq!(r_ver.error, Some(HotswapError::UnsupportedVersion(99)));

        // Trailing garbage byte
        let mut trailing = wire.clone();
        trailing.push(0xAA);
        let r_trail = hydrate_collar_bytes(&trailing, 10_500, &[]);
        assert!(r_trail.fail_closed_triggered);
        assert_eq!(r_trail.error, Some(HotswapError::TrailingBytes));

        // Broken audit tip (non-zero seq with all-zero genesis hash)
        let mut broken_tip = capsule.clone();
        broken_tip.audit_tip = PreservedAuditTip {
            last_seq: 7,
            last_entry_hash: GENESIS_AUDIT_HASH,
        };
        broken_tip.capsule_sha256 = broken_tip.compute_capsule_sha256();
        let r_tip = hydrate_collar_state(&broken_tip, 10_500);
        assert!(r_tip.fail_closed_triggered);
        assert_eq!(
            r_tip.error,
            Some(HotswapError::AuditChainBroken { last_seq: 7 })
        );
    }

    #[test]
    fn test_09_multi_generation_chained_hotswaps_preserve_invariants() {
        let mut state = sample_live_state();

        // Generation 1 -> 2 -> 3 across three consecutive live Collar hotswaps
        let c1 = export_collar_state(&state, 10_000);
        assert_eq!(c1.generation, 1);
        let r1 = hydrate_collar_bytes(&c1.to_bytes(), 10_200, &[]);
        assert!(!r1.fail_closed_triggered);
        state = r1.state;
        state.append_audit_event(15, 10, 1, 1, b"fs:read:/home/user/a.md:Allow");

        let c2 = export_collar_state(&state, 11_000);
        assert_eq!(c2.generation, 2);
        let r2 = hydrate_collar_bytes(&c2.to_bytes(), 11_500, &[]);
        assert!(!r2.fail_closed_triggered);
        state = r2.state;
        state.append_audit_event(16, 10, 1, 1, b"fs:read:/home/user/b.md:Allow");

        let c3 = export_collar_state(&state, 12_500);
        assert_eq!(c3.generation, 3);
        let r3 = hydrate_collar_bytes(&c3.to_bytes(), 13_000, &[]);
        assert!(!r3.fail_closed_triggered);
        state = r3.state;

        assert_eq!(state.generation, 3);
        assert_eq!(state.audit_tip.last_seq, 5);
        assert_eq!(state.taint_of(1003), TaintMarkState::Tainted);
        // PD 10 still active (expires 50_000), PD 20 pruned (expired at 12_000)
        assert!(state.check_request(10, CAP_FS_READ | CAP_FS_WRITE, 13_000));
        assert!(!state.check_request(20, CAP_NET_EGRESS, 13_000));
    }

    #[test]
    fn test_10_sha256_nist_fips_180_4_known_answer_vectors() {
        // SHA-256("") = e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855
        let empty = sha256(b"");
        assert_eq!(
            empty,
            [
                0xe3, 0xb0, 0xc4, 0x42, 0x98, 0xfc, 0x1c, 0x14, 0x9a, 0xfb, 0xf4, 0xc8, 0x99, 0x6f,
                0xb9, 0x24, 0x27, 0xae, 0x41, 0xe4, 0x64, 0x9b, 0x93, 0x4c, 0xa4, 0x95, 0x99, 0x1b,
                0x78, 0x52, 0xb8, 0x55,
            ]
        );
        // SHA-256("abc") = ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad
        let abc = sha256(b"abc");
        assert_eq!(
            abc,
            [
                0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea, 0x41, 0x41, 0x40, 0xde, 0x5d, 0xae,
                0x22, 0x23, 0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c, 0xb4, 0x10, 0xff, 0x61,
                0xf2, 0x00, 0x15, 0xad,
            ]
        );
    }
}
