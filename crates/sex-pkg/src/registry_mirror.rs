// SPDX-License-Identifier: GPL-3.0-only
//! Content-addressed multi-mirror package registry, deterministic SemVer lockfile
//! resolver, and offline air-gapped bundle exporter/importer for SexOS (`sex-pkg`).
//!
//! Designed for `#![no_std]` + `alloc` with `#![forbid(unsafe_code)]`:
//! - **Pure-Rust FIPS 180-4 SHA-256** verification for every fetched package blob.
//! - **Prioritized Multi-Mirror Failover (`RegistryMirrorPool`)** with automatic
//!   failover on timeout/transport failure and immediate quarantine of tampered mirrors.
//! - **Deterministic SemVer Constraint Solver (`SemVer`, `VersionReq`, `PackageManifest`,
//!   `ResolvedLockfile`)** supporting `^`, `~`, `>=`, `=`, `<`, `<=`, `>`, backtracking
//!   for diamond dependencies, conflict diagnostics, and dependency cycle detection.
//! - **Offline Air-Gapped Bundle (`AirGapBundle`)** for self-contained, integrity-verified
//!   export and import on disconnected SexOS nodes (ready for `graft`, `prune`, and `hotswap`).

#![forbid(unsafe_code)]

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt::{self, Write};

// ============================================================================
// Pure-Rust FIPS 180-4 SHA-256
// ============================================================================

const SHA256_H0: [u32; 8] = [
    0x6a09_e667,
    0xbb67_ae85,
    0x3c6e_f372,
    0xa54f_f53a,
    0x510e_527f,
    0x9b05_688c,
    0x1f83_d9ab,
    0x5be0_cd19,
];

const SHA256_K: [u32; 64] = [
    0x428a_2f98, 0x7137_4491, 0xb5c0_fbcf, 0xe9b5_dba5, 0x3956_c25b, 0x59f1_11f1, 0x923f_82a4,
    0xab1c_5ed5, 0xd807_aa98, 0x1283_5b01, 0x2431_85be, 0x550c_7dc3, 0x72be_5d74, 0x80de_b1fe,
    0x9bdc_06a7, 0xc19b_f174, 0xe49b_69c1, 0xefbe_4786, 0x0fc1_9dc6, 0x240c_a1cc, 0x2de9_2c6f,
    0x4a74_84aa, 0x5cb0_a9dc, 0x76f9_88da, 0x983e_5152, 0xa831_c66d, 0xb003_27c8, 0xbf59_7fc7,
    0xc6e0_0bf3, 0xd5a7_9147, 0x06ca_6351, 0x1429_2967, 0x27b7_0a85, 0x2e1b_2138, 0x4d2c_6dfc,
    0x5338_0d13, 0x650a_7354, 0x766a_0abb, 0x81c2_c92e, 0x9272_2c85, 0xa2bf_e8a1, 0xa81a_664b,
    0xc24b_8b70, 0xc76c_51a3, 0xd192_e819, 0xd699_0624, 0xf40e_3585, 0x106a_a070, 0x19a4_c116,
    0x1e37_6c08, 0x2748_774c, 0x34b0_bcb5, 0x391c_0cb3, 0x4ed8_aa4a, 0x5b9c_ca4f, 0x682e_6ff3,
    0x748f_82ee, 0x78a5_636f, 0x84c8_7814, 0x8cc7_0208, 0x90be_fffa, 0xa450_6ceb, 0xbef9_a3f7,
    0xc671_78f2,
];

/// Streaming pure-Rust FIPS 180-4 SHA-256 hasher.
#[derive(Clone, Debug)]
pub struct Sha256Hasher {
    state: [u32; 8],
    buffer: [u8; 64],
    buf_len: usize,
    total_bits: u64,
}

impl Default for Sha256Hasher {
    fn default() -> Self {
        Self::new()
    }
}

impl Sha256Hasher {
    /// Initializes a new FIPS 180-4 SHA-256 hasher.
    pub fn new() -> Self {
        Self {
            state: SHA256_H0,
            buffer: [0u8; 64],
            buf_len: 0,
            total_bits: 0,
        }
    }

    /// Feeds `data` into the hasher.
    pub fn update(&mut self, mut data: &[u8]) {
        self.total_bits = self.total_bits.wrapping_add((data.len() as u64) << 3);

        if self.buf_len > 0 {
            let take = (64 - self.buf_len).min(data.len());
            self.buffer[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                let block = self.buffer;
                self.compress(&block);
                self.buf_len = 0;
            }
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

    /// Finalizes the digest and returns the 32-byte SHA-256 hash.
    pub fn finalize(mut self) -> [u8; 32] {
        let bit_len = self.total_bits;

        // Append 0x80 padding byte.
        self.buffer[self.buf_len] = 0x80;
        self.buf_len += 1;

        if self.buf_len > 56 {
            for b in &mut self.buffer[self.buf_len..64] {
                *b = 0;
            }
            let block = self.buffer;
            self.compress(&block);
            self.buf_len = 0;
        }

        for b in &mut self.buffer[self.buf_len..56] {
            *b = 0;
        }
        self.buffer[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let final_block = self.buffer;
        self.compress(&final_block);

        let mut out = [0u8; 32];
        for (i, word) in self.state.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for (i, chunk) in block.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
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

/// Computes the pure-Rust FIPS 180-4 SHA-256 digest of `data`.
pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut h = Sha256Hasher::new();
    h.update(data);
    h.finalize()
}

/// Encodes `bytes` as lowercase hexadecimal.
pub fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// Decodes a fixed-size hexadecimal string into `[u8; N]`.
pub fn hex_decode<const N: usize>(s: &str) -> Option<[u8; N]> {
    let s = s.trim();
    if s.len() != N * 2 {
        return None;
    }
    let bytes = s.as_bytes();
    let mut out = [0u8; N];
    for i in 0..N {
        let hi = (bytes[i * 2] as char).to_digit(16)? as u8;
        let lo = (bytes[i * 2 + 1] as char).to_digit(16)? as u8;
        out[i] = (hi << 4) | lo;
    }
    Some(out)
}

// ============================================================================
// Multi-Mirror Prioritized Failover & Quarantine
// ============================================================================

/// Why a mirror was placed in quarantine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuarantineReason {
    /// Mirror served a blob whose SHA-256 digest did not match the signed manifest digest.
    DigestMismatch {
        expected: [u8; 32],
        actual: [u8; 32],
    },
    /// Mirror was manually quarantined by the operator.
    Manual,
}

/// Current operational health state of a [`MirrorEndpoint`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MirrorStatus {
    Healthy,
    Degraded { consecutive_failures: u32 },
    Quarantined { reason: QuarantineReason },
}

/// A single package registry mirror endpoint with priority and health telemetry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MirrorEndpoint {
    pub id: String,
    pub base_url: String,
    /// Lower numeric priority is tried first (e.g. `0` = primary, `10` = secondary).
    pub priority: u16,
    pub region: String,
    pub status: MirrorStatus,
    pub bytes_fetched: u64,
    pub verified_fetches: u64,
    pub timeout_count: u32,
    pub hash_mismatch_count: u32,
}

impl MirrorEndpoint {
    /// Creates a healthy mirror endpoint with the given identifier, base URL, and priority.
    pub fn new(id: impl Into<String>, base_url: impl Into<String>, priority: u16) -> Self {
        Self {
            id: id.into(),
            base_url: base_url.into(),
            priority,
            region: String::from("global"),
            status: MirrorStatus::Healthy,
            bytes_fetched: 0,
            verified_fetches: 0,
            timeout_count: 0,
            hash_mismatch_count: 0,
        }
    }

    /// Sets the geographic or network region label for this mirror.
    pub fn with_region(mut self, region: impl Into<String>) -> Self {
        self.region = region.into();
        self
    }

    /// Returns `true` if this mirror has been quarantined due to tamper or operator action.
    pub fn is_quarantined(&self) -> bool {
        matches!(self.status, MirrorStatus::Quarantined { .. })
    }

    /// Returns `true` if this mirror is eligible for blob fetch attempts.
    pub fn is_available(&self) -> bool {
        !self.is_quarantined()
    }
}

/// Transport-layer error returned by a mirror fetch callback.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MirrorFetchError {
    Timeout,
    NotFound,
    Transport(String),
}

/// Outcome of a single mirror fetch attempt recorded in [`VerifiedBlob`] or [`MirrorPoolError`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MirrorAttemptOutcome {
    Verified,
    TimedOut,
    NotFound,
    TransportError(String),
    DigestMismatch { actual: [u8; 32] },
}

/// Audit trail entry for a single mirror fetch attempt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MirrorAttempt {
    pub mirror_id: String,
    pub outcome: MirrorAttemptOutcome,
}

/// A downloaded and SHA-256-verified artifact blob together with its failover audit trail.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedBlob {
    pub digest: [u8; 32],
    pub mirror_id: String,
    pub payload: Vec<u8>,
    pub attempts: Vec<MirrorAttempt>,
}

/// Errors returned by [`RegistryMirrorPool::fetch_verified_blob`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MirrorPoolError {
    NoMirrorsConfigured,
    AllMirrorsQuarantined,
    AllMirrorsExhausted { attempts: Vec<MirrorAttempt> },
}

/// Prioritized pool of content-addressed package registry mirrors with automatic
/// SHA-256 verification, failover, and tamper quarantine.
#[derive(Clone, Debug, Default)]
pub struct RegistryMirrorPool {
    mirrors: Vec<MirrorEndpoint>,
}

impl RegistryMirrorPool {
    /// Creates an empty mirror pool.
    pub fn new() -> Self {
        Self {
            mirrors: Vec::new(),
        }
    }

    /// Registers a mirror endpoint, maintaining deterministic `(priority, id)` order.
    ///
    /// If a mirror with the same `id` already exists, it is replaced.
    pub fn add_mirror(&mut self, endpoint: MirrorEndpoint) {
        if let Some(pos) = self.mirrors.iter().position(|m| m.id == endpoint.id) {
            self.mirrors[pos] = endpoint;
        } else {
            self.mirrors.push(endpoint);
        }
        self.mirrors
            .sort_by(|a, b| a.priority.cmp(&b.priority).then_with(|| a.id.cmp(&b.id)));
    }

    /// Removes a mirror by `id`, returning it if present.
    pub fn prune_mirror(&mut self, id: &str) -> Option<MirrorEndpoint> {
        let pos = self.mirrors.iter().position(|m| m.id == id)?;
        Some(self.mirrors.remove(pos))
    }

    /// Returns all mirrors in deterministic priority order.
    pub fn mirrors(&self) -> &[MirrorEndpoint] {
        &self.mirrors
    }

    /// Looks up a mirror by `id`.
    pub fn get(&self, id: &str) -> Option<&MirrorEndpoint> {
        self.mirrors.iter().find(|m| m.id == id)
    }

    /// Returns all currently quarantined mirrors.
    pub fn quarantined_mirrors(&self) -> Vec<&MirrorEndpoint> {
        self.mirrors.iter().filter(|m| m.is_quarantined()).collect()
    }

    /// Manually quarantines a mirror by `id`. Returns `true` if found.
    pub fn quarantine_mirror(&mut self, id: &str, reason: QuarantineReason) -> bool {
        if let Some(m) = self.mirrors.iter_mut().find(|m| m.id == id) {
            m.status = MirrorStatus::Quarantined { reason };
            true
        } else {
            false
        }
    }

    /// Rehabilitates a quarantined mirror back to [`MirrorStatus::Healthy`] after operator
    /// verification or mirror `hotswap`. Returns `true` if found.
    pub fn rehabilitate_mirror(&mut self, id: &str) -> bool {
        if let Some(m) = self.mirrors.iter_mut().find(|m| m.id == id) {
            m.status = MirrorStatus::Healthy;
            true
        } else {
            false
        }
    }

    /// Fetches `artifact_path` from mirrors in priority order, verifying the pure-Rust
    /// FIPS 180-4 SHA-256 digest of every candidate payload against `expected_digest`.
    ///
    /// - On timeout, not-found, or transport error: marks the mirror degraded and fails over
    ///   to the next available mirror.
    /// - On SHA-256 digest mismatch: **immediately quarantines** the tampered mirror and
    ///   automatically fails over to the next available mirror.
    pub fn fetch_verified_blob<F>(
        &mut self,
        artifact_path: &str,
        expected_digest: [u8; 32],
        mut fetcher: F,
    ) -> Result<VerifiedBlob, MirrorPoolError>
    where
        F: FnMut(&MirrorEndpoint, &str) -> Result<Vec<u8>, MirrorFetchError>,
    {
        if self.mirrors.is_empty() {
            return Err(MirrorPoolError::NoMirrorsConfigured);
        }

        if self.mirrors.iter().all(|m| m.is_quarantined()) {
            return Err(MirrorPoolError::AllMirrorsQuarantined);
        }

        let mut attempts = Vec::new();

        for mirror in &mut self.mirrors {
            if mirror.is_quarantined() {
                continue;
            }

            match fetcher(mirror, artifact_path) {
                Ok(payload) => {
                    let actual = sha256(&payload);
                    if actual == expected_digest {
                        mirror.status = MirrorStatus::Healthy;
                        mirror.verified_fetches += 1;
                        mirror.bytes_fetched =
                            mirror.bytes_fetched.saturating_add(payload.len() as u64);
                        let mirror_id = mirror.id.clone();
                        attempts.push(MirrorAttempt {
                            mirror_id: mirror_id.clone(),
                            outcome: MirrorAttemptOutcome::Verified,
                        });
                        return Ok(VerifiedBlob {
                            digest: expected_digest,
                            mirror_id,
                            payload,
                            attempts,
                        });
                    }

                    // Tampered or corrupted artifact: quarantine this mirror immediately.
                    mirror.hash_mismatch_count += 1;
                    mirror.status = MirrorStatus::Quarantined {
                        reason: QuarantineReason::DigestMismatch {
                            expected: expected_digest,
                            actual,
                        },
                    };
                    attempts.push(MirrorAttempt {
                        mirror_id: mirror.id.clone(),
                        outcome: MirrorAttemptOutcome::DigestMismatch { actual },
                    });
                }
                Err(MirrorFetchError::Timeout) => {
                    mirror.timeout_count += 1;
                    let prev = match mirror.status {
                        MirrorStatus::Degraded {
                            consecutive_failures,
                        } => consecutive_failures,
                        _ => 0,
                    };
                    mirror.status = MirrorStatus::Degraded {
                        consecutive_failures: prev.saturating_add(1),
                    };
                    attempts.push(MirrorAttempt {
                        mirror_id: mirror.id.clone(),
                        outcome: MirrorAttemptOutcome::TimedOut,
                    });
                }
                Err(MirrorFetchError::NotFound) => {
                    let prev = match mirror.status {
                        MirrorStatus::Degraded {
                            consecutive_failures,
                        } => consecutive_failures,
                        _ => 0,
                    };
                    mirror.status = MirrorStatus::Degraded {
                        consecutive_failures: prev.saturating_add(1),
                    };
                    attempts.push(MirrorAttempt {
                        mirror_id: mirror.id.clone(),
                        outcome: MirrorAttemptOutcome::NotFound,
                    });
                }
                Err(MirrorFetchError::Transport(msg)) => {
                    let prev = match mirror.status {
                        MirrorStatus::Degraded {
                            consecutive_failures,
                        } => consecutive_failures,
                        _ => 0,
                    };
                    mirror.status = MirrorStatus::Degraded {
                        consecutive_failures: prev.saturating_add(1),
                    };
                    attempts.push(MirrorAttempt {
                        mirror_id: mirror.id.clone(),
                        outcome: MirrorAttemptOutcome::TransportError(msg),
                    });
                }
            }
        }

        Err(MirrorPoolError::AllMirrorsExhausted { attempts })
    }
}

// ============================================================================
// Deterministic SemVer & Version Constraints
// ============================================================================

/// Error returned while parsing a [`SemVer`] or [`VersionReq`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SemVerError {
    Empty,
    InvalidFormat(String),
    InvalidNumber(String),
    UnknownOperator(String),
}

/// Semantic version (`major.minor.patch`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SemVer {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl SemVer {
    /// Constructs a `SemVer` from `(major, minor, patch)`.
    pub const fn new(major: u32, minor: u32, patch: u32) -> Self {
        Self {
            major,
            minor,
            patch,
        }
    }

    /// Parses a strict `major.minor.patch` semantic version string.
    pub fn parse(input: &str) -> Result<Self, SemVerError> {
        let s = input.trim();
        if s.is_empty() {
            return Err(SemVerError::Empty);
        }
        let mut parts = s.split('.');
        let major_s = parts
            .next()
            .ok_or_else(|| SemVerError::InvalidFormat(s.to_string()))?;
        let minor_s = parts
            .next()
            .ok_or_else(|| SemVerError::InvalidFormat(s.to_string()))?;
        let patch_s = parts
            .next()
            .ok_or_else(|| SemVerError::InvalidFormat(s.to_string()))?;
        if parts.next().is_some() {
            return Err(SemVerError::InvalidFormat(s.to_string()));
        }
        Ok(Self {
            major: parse_u32_strict(major_s)?,
            minor: parse_u32_strict(minor_s)?,
            patch: parse_u32_strict(patch_s)?,
        })
    }
}

fn parse_u32_strict(s: &str) -> Result<u32, SemVerError> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(SemVerError::InvalidNumber(s.to_string()));
    }
    s.parse::<u32>()
        .map_err(|_| SemVerError::InvalidNumber(s.to_string()))
}

impl fmt::Display for SemVer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// Comparison operator for a single SemVer comparator.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ComparatorOp {
    Caret,
    Tilde,
    GreaterEq,
    Exact,
    Less,
    LessEq,
    Greater,
}

impl ComparatorOp {
    pub fn as_str(self) -> &'static str {
        match self {
            ComparatorOp::Caret => "^",
            ComparatorOp::Tilde => "~",
            ComparatorOp::GreaterEq => ">=",
            ComparatorOp::Exact => "=",
            ComparatorOp::Less => "<",
            ComparatorOp::LessEq => "<=",
            ComparatorOp::Greater => ">",
        }
    }
}

/// A single SemVer constraint predicate (e.g. `^1.2.3`, `~0.4.1`, `>=2.0.0`, `=1.0.0`, `<3.0.0`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Comparator {
    pub op: ComparatorOp,
    pub version: SemVer,
}

impl Comparator {
    /// Parses a single comparator string. Bare versions (e.g. `"1.2.3"`) default to `^1.2.3`.
    pub fn parse(input: &str) -> Result<Self, SemVerError> {
        let s = input.trim();
        if s.is_empty() {
            return Err(SemVerError::Empty);
        }

        let (op, rest) = if let Some(r) = s.strip_prefix(">=") {
            (ComparatorOp::GreaterEq, r)
        } else if let Some(r) = s.strip_prefix("<=") {
            (ComparatorOp::LessEq, r)
        } else if let Some(r) = s.strip_prefix('^') {
            (ComparatorOp::Caret, r)
        } else if let Some(r) = s.strip_prefix('~') {
            (ComparatorOp::Tilde, r)
        } else if let Some(r) = s.strip_prefix('=') {
            (ComparatorOp::Exact, r)
        } else if let Some(r) = s.strip_prefix('<') {
            (ComparatorOp::Less, r)
        } else if let Some(r) = s.strip_prefix('>') {
            (ComparatorOp::Greater, r)
        } else if s.as_bytes()[0].is_ascii_digit() {
            (ComparatorOp::Caret, s)
        } else {
            return Err(SemVerError::UnknownOperator(s.to_string()));
        };

        let version = SemVer::parse(rest.trim())?;
        Ok(Self { op, version })
    }

    /// Evaluates whether `candidate` satisfies this comparator.
    pub fn matches(&self, candidate: SemVer) -> bool {
        let v = self.version;
        match self.op {
            ComparatorOp::Caret => {
                if candidate < v {
                    return false;
                }
                if v.major > 0 {
                    candidate.major == v.major
                } else if v.minor > 0 {
                    candidate.major == 0 && candidate.minor == v.minor
                } else {
                    candidate.major == 0 && candidate.minor == 0 && candidate.patch == v.patch
                }
            }
            ComparatorOp::Tilde => {
                candidate >= v && candidate.major == v.major && candidate.minor == v.minor
            }
            ComparatorOp::GreaterEq => candidate >= v,
            ComparatorOp::Exact => candidate == v,
            ComparatorOp::Less => candidate < v,
            ComparatorOp::LessEq => candidate <= v,
            ComparatorOp::Greater => candidate > v,
        }
    }
}

impl fmt::Display for Comparator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}", self.op.as_str(), self.version)
    }
}

/// Conjunction of one or more SemVer [`Comparator`]s (e.g. `">=1.2.0, <2.0.0"`).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct VersionReq {
    pub comparators: Vec<Comparator>,
}

impl VersionReq {
    /// Parses a comma-separated SemVer requirement expression.
    pub fn parse(input: &str) -> Result<Self, SemVerError> {
        let s = input.trim();
        if s.is_empty() {
            return Err(SemVerError::Empty);
        }
        let mut comparators = Vec::new();
        for part in s.split(',') {
            comparators.push(Comparator::parse(part)?);
        }
        Ok(Self { comparators })
    }

    /// Returns `true` if `candidate` satisfies every comparator in this requirement.
    pub fn matches(&self, candidate: SemVer) -> bool {
        self.comparators.iter().all(|c| c.matches(candidate))
    }
}

impl fmt::Display for VersionReq {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, comp) in self.comparators.iter().enumerate() {
            if i > 0 {
                f.write_str(", ")?;
            }
            write!(f, "{comp}")?;
        }
        Ok(())
    }
}

// ============================================================================
// Package Manifests, Deterministic Dependency Resolver & ResolvedLockfile
// ============================================================================

/// A dependency requirement declared by a root request or a [`PackageManifest`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DependencySpec {
    pub name: String,
    pub req: VersionReq,
}

impl DependencySpec {
    pub fn new(name: impl Into<String>, req: VersionReq) -> Self {
        Self {
            name: name.into(),
            req,
        }
    }

    /// Convenience constructor parsing `req_str` into a [`VersionReq`].
    pub fn parse(name: impl Into<String>, req_str: &str) -> Result<Self, SemVerError> {
        Ok(Self {
            name: name.into(),
            req: VersionReq::parse(req_str)?,
        })
    }
}

/// Signed registry metadata for a specific package version.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageManifest {
    pub name: String,
    pub version: SemVer,
    /// Expected SHA-256 digest of the signed `.sexpkg` artifact blob.
    pub sha256: [u8; 32],
    /// Relative path on registry mirrors (e.g. `"packages/silk-shell-1.2.0.sexpkg"`).
    pub artifact_path: String,
    pub dependencies: Vec<DependencySpec>,
    pub yanked: bool,
}

impl PackageManifest {
    /// Creates a non-yanked package manifest with default artifact path `"packages/<name>-<version>.sexpkg"`.
    pub fn new(name: impl Into<String>, version: SemVer, sha256: [u8; 32]) -> Self {
        let name = name.into();
        let artifact_path = format!("packages/{name}-{version}.sexpkg");
        Self {
            name,
            version,
            sha256,
            artifact_path,
            dependencies: Vec::new(),
            yanked: false,
        }
    }

    pub fn with_artifact_path(mut self, path: impl Into<String>) -> Self {
        self.artifact_path = path.into();
        self
    }

    pub fn with_dep(mut self, dep: DependencySpec) -> Self {
        self.dependencies.push(dep);
        self
    }

    pub fn with_yanked(mut self, yanked: bool) -> Self {
        self.yanked = yanked;
        self
    }
}

/// A single resolved and SHA-256-pinned package entry inside [`ResolvedLockfile`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LockedPackage {
    pub name: String,
    pub version: SemVer,
    pub sha256: [u8; 32],
    pub artifact_path: String,
    /// Direct dependencies resolved to exact versions, sorted by package name.
    pub dependencies: Vec<(String, SemVer)>,
}

/// Domain separator for canonical lockfile integrity digests.
pub const LOCKFILE_DOMAIN: &[u8] = b"SexPkg resolved-lockfile v1\0";

/// Deterministic, content-addressed lockfile produced by [`RegistryIndex::resolve`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedLockfile {
    pub schema_version: u32,
    /// Canonically sorted by `(name, version)`.
    pub packages: Vec<LockedPackage>,
    /// Canonical SHA-256 digest over `schema_version` and every locked package entry.
    pub lockfile_sha256: [u8; 32],
}

impl ResolvedLockfile {
    /// Constructs a canonically sorted lockfile and computes its `lockfile_sha256`.
    pub fn from_packages(mut packages: Vec<LockedPackage>) -> Self {
        for pkg in &mut packages {
            pkg.dependencies
                .sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        }
        packages.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.version.cmp(&b.version)));
        let lockfile_sha256 = compute_lockfile_digest(1, &packages);
        Self {
            schema_version: 1,
            packages,
            lockfile_sha256,
        }
    }

    /// Verifies that `lockfile_sha256` matches the current package entries.
    pub fn verify_integrity(&self) -> bool {
        compute_lockfile_digest(self.schema_version, &self.packages) == self.lockfile_sha256
    }

    /// Looks up a resolved package by name.
    pub fn get(&self, name: &str) -> Option<&LockedPackage> {
        self.packages.iter().find(|p| p.name == name)
    }

    /// Renders a deterministic human-readable lockfile representation.
    pub fn to_canonical_text(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "schema_version={}", self.schema_version);
        let _ = writeln!(out, "lockfile_sha256={}", hex_encode(&self.lockfile_sha256));
        for pkg in &self.packages {
            let _ = writeln!(out, "\n[[package]]");
            let _ = writeln!(out, "name={}", pkg.name);
            let _ = writeln!(out, "version={}", pkg.version);
            let _ = writeln!(out, "sha256={}", hex_encode(&pkg.sha256));
            let _ = writeln!(out, "artifact_path={}", pkg.artifact_path);
            for (dep_name, dep_ver) in &pkg.dependencies {
                let _ = writeln!(out, "dep={dep_name}@{dep_ver}");
            }
        }
        out
    }
}

fn hash_len_prefixed(h: &mut Sha256Hasher, bytes: &[u8]) {
    h.update(&(bytes.len() as u64).to_le_bytes());
    h.update(bytes);
}

fn compute_lockfile_digest(schema_version: u32, packages: &[LockedPackage]) -> [u8; 32] {
    let mut h = Sha256Hasher::new();
    h.update(LOCKFILE_DOMAIN);
    h.update(&schema_version.to_le_bytes());
    h.update(&(packages.len() as u64).to_le_bytes());
    for pkg in packages {
        hash_len_prefixed(&mut h, pkg.name.as_bytes());
        h.update(&pkg.version.major.to_le_bytes());
        h.update(&pkg.version.minor.to_le_bytes());
        h.update(&pkg.version.patch.to_le_bytes());
        h.update(&pkg.sha256);
        hash_len_prefixed(&mut h, pkg.artifact_path.as_bytes());
        h.update(&(pkg.dependencies.len() as u64).to_le_bytes());
        for (dep_name, dep_ver) in &pkg.dependencies {
            hash_len_prefixed(&mut h, dep_name.as_bytes());
            h.update(&dep_ver.major.to_le_bytes());
            h.update(&dep_ver.minor.to_le_bytes());
            h.update(&dep_ver.patch.to_le_bytes());
        }
    }
    h.finalize()
}

/// Errors produced by deterministic SemVer dependency resolution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResolveError {
    /// Referenced package does not exist in the registry index.
    MissingPackage { name: String, required_by: String },
    /// No non-yanked version satisfies the declared constraint.
    NoMatchingVersion {
        name: String,
        req: String,
        required_by: String,
    },
    /// Multiple packages impose mutually incompatible constraints on `name`.
    DiamondConflict {
        name: String,
        constraints: Vec<(String, String)>,
    },
    /// Dependency graph contains a cycle (e.g. `["a", "b", "a"]`).
    CycleDetected { cycle: Vec<String> },
}

/// In-memory package registry index supporting deterministic SemVer resolution.
#[derive(Clone, Debug, Default)]
pub struct RegistryIndex {
    packages: BTreeMap<String, Vec<PackageManifest>>,
}

impl RegistryIndex {
    /// Creates an empty registry index.
    pub fn new() -> Self {
        Self {
            packages: BTreeMap::new(),
        }
    }

    /// Registers a [`PackageManifest`] in the index.
    ///
    /// Versions for each package are kept canonically sorted in descending order
    /// (highest SemVer first) so resolution is strictly deterministic.
    pub fn publish(&mut self, manifest: PackageManifest) {
        let entry = self.packages.entry(manifest.name.clone()).or_default();
        if let Some(pos) = entry.iter().position(|m| m.version == manifest.version) {
            entry[pos] = manifest;
        } else {
            entry.push(manifest);
        }
        entry.sort_by(|a, b| b.version.cmp(&a.version));
    }

    /// Resolves `roots` into a deterministic, acyclic, SHA-256-pinned [`ResolvedLockfile`].
    pub fn resolve(&self, roots: &[DependencySpec]) -> Result<ResolvedLockfile, ResolveError> {
        let mut constraints: BTreeMap<String, Vec<(String, VersionReq)>> = BTreeMap::new();
        for root in roots {
            constraints
                .entry(root.name.clone())
                .or_default()
                .push((String::from("root"), root.req.clone()));
        }

        let mut selected: BTreeMap<String, PackageManifest> = BTreeMap::new();
        let mut best_error: Option<ResolveError> = None;

        if self.solve_recursive(&mut selected, &mut constraints, &mut best_error) {
            let mut locked = Vec::with_capacity(selected.len());
            for manifest in selected.values() {
                let mut resolved_deps = Vec::with_capacity(manifest.dependencies.len());
                for dep in &manifest.dependencies {
                    if let Some(dep_manifest) = selected.get(&dep.name) {
                        resolved_deps.push((dep.name.clone(), dep_manifest.version));
                    }
                }
                locked.push(LockedPackage {
                    name: manifest.name.clone(),
                    version: manifest.version,
                    sha256: manifest.sha256,
                    artifact_path: manifest.artifact_path.clone(),
                    dependencies: resolved_deps,
                });
            }
            return Ok(ResolvedLockfile::from_packages(locked));
        }

        Err(best_error.unwrap_or_else(|| ResolveError::NoMatchingVersion {
            name: String::from("unknown"),
            req: String::new(),
            required_by: String::from("root"),
        }))
    }

    fn solve_recursive(
        &self,
        selected: &mut BTreeMap<String, PackageManifest>,
        constraints: &mut BTreeMap<String, Vec<(String, VersionReq)>>,
        best_error: &mut Option<ResolveError>,
    ) -> bool {
        // Pick the lexicographically first unresolved package with active constraints.
        let next_pkg = constraints
            .keys()
            .find(|name| !selected.contains_key(*name))
            .cloned();

        let Some(pkg_name) = next_pkg else {
            // Every constrained package has a consistent selection. A cyclic
            // selection is a dead end, not a final answer: backtrack so another
            // candidate (an older version without the cycle) can be tried.
            if let Some(cycle) = detect_cycle(selected) {
                record_error(best_error, ResolveError::CycleDetected { cycle });
                return false;
            }
            return true;
        };

        let active_constraints = constraints.get(&pkg_name).cloned().unwrap_or_default();

        let Some(available) = self.packages.get(&pkg_name) else {
            let required_by = active_constraints
                .first()
                .map(|(r, _)| r.clone())
                .unwrap_or_else(|| String::from("root"));
            record_error(
                best_error,
                ResolveError::MissingPackage {
                    name: pkg_name,
                    required_by,
                },
            );
            return false;
        };

        // Candidates are already sorted descending (highest SemVer first).
        let candidates: Vec<&PackageManifest> = available
            .iter()
            .filter(|m| !m.yanked)
            .filter(|m| active_constraints.iter().all(|(_, req)| req.matches(m.version)))
            .collect();

        if candidates.is_empty() {
            if active_constraints.len() > 1 {
                let mut pairs: Vec<(String, String)> = active_constraints
                    .iter()
                    .map(|(src, req)| (src.clone(), req.to_string()))
                    .collect();
                pairs.sort();
                record_error(
                    best_error,
                    ResolveError::DiamondConflict {
                        name: pkg_name,
                        constraints: pairs,
                    },
                );
            } else {
                let (required_by, req_str) = active_constraints
                    .first()
                    .map(|(r, q)| (r.clone(), q.to_string()))
                    .unwrap_or_else(|| (String::from("root"), String::new()));
                record_error(
                    best_error,
                    ResolveError::NoMatchingVersion {
                        name: pkg_name,
                        req: req_str,
                        required_by,
                    },
                );
            }
            return false;
        }

        for candidate in candidates {
            let source_label = format!("{}@{}", candidate.name, candidate.version);

            // Check immediate compatibility with already-selected packages.
            let mut compatible = true;
            for dep in &candidate.dependencies {
                if let Some(existing) = selected.get(&dep.name) {
                    if !dep.req.matches(existing.version) {
                        let mut pairs: Vec<(String, String)> = constraints
                            .get(&dep.name)
                            .cloned()
                            .unwrap_or_default()
                            .into_iter()
                            .map(|(src, req)| (src, req.to_string()))
                            .collect();
                        pairs.push((source_label.clone(), dep.req.to_string()));
                        pairs.sort();
                        record_error(
                            best_error,
                            ResolveError::DiamondConflict {
                                name: dep.name.clone(),
                                constraints: pairs,
                            },
                        );
                        compatible = false;
                        break;
                    }
                }
            }
            if !compatible {
                continue;
            }

            // Tentatively select this candidate and push its dependency constraints.
            selected.insert(pkg_name.clone(), candidate.clone());
            let mut added_keys = Vec::new();
            for dep in &candidate.dependencies {
                constraints
                    .entry(dep.name.clone())
                    .or_default()
                    .push((source_label.clone(), dep.req.clone()));
                added_keys.push(dep.name.clone());
            }

            if self.solve_recursive(selected, constraints, best_error) {
                return true;
            }

            // Backtrack: remove tentative constraints and selection.
            for key in added_keys {
                if let Some(list) = constraints.get_mut(&key) {
                    list.pop();
                    if list.is_empty() {
                        constraints.remove(&key);
                    }
                }
            }
            selected.remove(&pkg_name);
        }

        false
    }
}

/// Keeps the most specific diagnostic error encountered during backtracking.
fn record_error(slot: &mut Option<ResolveError>, candidate: ResolveError) {
    let rank = |e: &ResolveError| match e {
        ResolveError::CycleDetected { .. } => 4,
        ResolveError::DiamondConflict { .. } => 3,
        ResolveError::MissingPackage { .. } => 2,
        ResolveError::NoMatchingVersion { .. } => 1,
    };
    let replace = match slot {
        None => true,
        Some(existing) => rank(&candidate) > rank(existing),
    };
    if replace {
        *slot = Some(candidate);
    }
}

/// Deterministic DFS cycle detector over the resolved dependency graph.
fn detect_cycle(selected: &BTreeMap<String, PackageManifest>) -> Option<Vec<String>> {
    let mut visited: BTreeSet<&str> = BTreeSet::new();
    let mut stack: Vec<&str> = Vec::new();
    let mut on_stack: BTreeSet<&str> = BTreeSet::new();

    for name in selected.keys() {
        if !visited.contains(name.as_str()) {
            if let Some(cycle) = dfs_cycle(
                name.as_str(),
                selected,
                &mut visited,
                &mut stack,
                &mut on_stack,
            ) {
                return Some(cycle);
            }
        }
    }
    None
}

fn dfs_cycle<'a>(
    node: &'a str,
    selected: &'a BTreeMap<String, PackageManifest>,
    visited: &mut BTreeSet<&'a str>,
    stack: &mut Vec<&'a str>,
    on_stack: &mut BTreeSet<&'a str>,
) -> Option<Vec<String>> {
    visited.insert(node);
    stack.push(node);
    on_stack.insert(node);

    if let Some(manifest) = selected.get(node) {
        let mut deps: Vec<&str> = manifest
            .dependencies
            .iter()
            .map(|d| d.name.as_str())
            .collect();
        deps.sort_unstable();
        for dep in deps {
            if on_stack.contains(dep) {
                let start = stack.iter().position(|&n| n == dep).unwrap_or(0);
                let mut cycle: Vec<String> = stack[start..].iter().map(|&s| s.to_string()).collect();
                cycle.push(dep.to_string());
                return Some(cycle);
            }
            if !visited.contains(dep) {
                if let Some(cycle) = dfs_cycle(dep, selected, visited, stack, on_stack) {
                    return Some(cycle);
                }
            }
        }
    }

    stack.pop();
    on_stack.remove(node);
    None
}

// ============================================================================
// Offline Air-Gapped Bundle (AirGapBundle)
// ============================================================================

/// Magic header identifying a SexOS offline air-gapped package bundle.
pub const AIRGAP_MAGIC: [u8; 8] = *b"SEXAIR01";

/// Errors returned during [`AirGapBundle`] export, verification, or import.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AirGapError {
    InvalidMagic,
    Truncated,
    TrailingBytes,
    InvalidUtf8,
    LockfileIntegrityFailed,
    MissingBlob {
        package: String,
    },
    BlobDigestMismatch {
        package: String,
        expected: [u8; 32],
        actual: [u8; 32],
    },
    BundleDigestMismatch {
        expected: [u8; 32],
        actual: [u8; 32],
    },
    UnsupportedSchemaVersion(u32),
}

/// Self-contained, SHA-256-verified package bundle for offline air-gapped SexOS deployments.
///
/// Bundles a [`ResolvedLockfile`] together with every pinned package blob so an offline
/// machine can verify and `graft` or `hotswap` packages with zero network access.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AirGapBundle {
    pub lockfile: ResolvedLockfile,
    /// Map of `package_name -> verified_blob_bytes`.
    pub blobs: BTreeMap<String, Vec<u8>>,
    /// Whole-bundle SHA-256 trailer digest covering header, lockfile metadata, and all blobs.
    pub bundle_sha256: [u8; 32],
}

impl AirGapBundle {
    /// Exports a verified offline bundle from a [`ResolvedLockfile`] and its package blobs.
    ///
    /// Rejects missing blobs, corrupted lockfiles, or any blob whose SHA-256 digest does not
    /// match the lockfile's pinned digest.
    pub fn export(
        lockfile: ResolvedLockfile,
        blobs: &BTreeMap<String, Vec<u8>>,
    ) -> Result<Self, AirGapError> {
        if !lockfile.verify_integrity() {
            return Err(AirGapError::LockfileIntegrityFailed);
        }

        let mut verified_blobs = BTreeMap::new();
        for pkg in &lockfile.packages {
            let Some(payload) = blobs.get(&pkg.name) else {
                return Err(AirGapError::MissingBlob {
                    package: pkg.name.clone(),
                });
            };
            let actual = sha256(payload);
            if actual != pkg.sha256 {
                return Err(AirGapError::BlobDigestMismatch {
                    package: pkg.name.clone(),
                    expected: pkg.sha256,
                    actual,
                });
            }
            verified_blobs.insert(pkg.name.clone(), payload.clone());
        }

        let body = encode_airgap_body(&lockfile, &verified_blobs);
        let bundle_sha256 = sha256(&body);
        Ok(Self {
            lockfile,
            blobs: verified_blobs,
            bundle_sha256,
        })
    }

    /// Serializes this bundle into a self-contained binary archive with trailing SHA-256.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut bytes = encode_airgap_body(&self.lockfile, &self.blobs);
        bytes.extend_from_slice(&self.bundle_sha256);
        bytes
    }

    /// Deserializes and cryptographically verifies an offline air-gapped bundle from bytes.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, AirGapError> {
        // Minimum size: magic (8) + schema (4) + lockfile_sha (32) + count (4) + trailer (32)
        if bytes.len() < 8 + 4 + 32 + 4 + 32 {
            return Err(AirGapError::Truncated);
        }
        if bytes[..8] != AIRGAP_MAGIC {
            return Err(AirGapError::InvalidMagic);
        }

        let (body, trailer) = bytes.split_at(bytes.len() - 32);
        let mut expected_bundle_sha = [0u8; 32];
        expected_bundle_sha.copy_from_slice(trailer);
        let actual_bundle_sha = sha256(body);
        if actual_bundle_sha != expected_bundle_sha {
            return Err(AirGapError::BundleDigestMismatch {
                expected: expected_bundle_sha,
                actual: actual_bundle_sha,
            });
        }

        let mut cur = ByteCursor::new(&body[8..]);
        let schema_version = cur.read_u32()?;
        if schema_version != 1 {
            return Err(AirGapError::UnsupportedSchemaVersion(schema_version));
        }
        let lockfile_sha256 = cur.read_array::<32>()?;
        let pkg_count = cur.read_u32()? as usize;

        let mut packages = Vec::with_capacity(pkg_count);
        let mut blobs = BTreeMap::new();

        for _ in 0..pkg_count {
            let name = cur.read_str_u16()?;
            let major = cur.read_u32()?;
            let minor = cur.read_u32()?;
            let patch = cur.read_u32()?;
            let version = SemVer::new(major, minor, patch);
            let artifact_path = cur.read_str_u16()?;
            let pkg_sha = cur.read_array::<32>()?;

            let dep_count = cur.read_u16()? as usize;
            let mut dependencies = Vec::with_capacity(dep_count);
            for _ in 0..dep_count {
                let dep_name = cur.read_str_u16()?;
                let d_maj = cur.read_u32()?;
                let d_min = cur.read_u32()?;
                let d_pat = cur.read_u32()?;
                dependencies.push((dep_name, SemVer::new(d_maj, d_min, d_pat)));
            }

            let payload_len = cur.read_u64()? as usize;
            let payload = cur.read_slice(payload_len)?.to_vec();

            let actual_pkg_sha = sha256(&payload);
            if actual_pkg_sha != pkg_sha {
                return Err(AirGapError::BlobDigestMismatch {
                    package: name,
                    expected: pkg_sha,
                    actual: actual_pkg_sha,
                });
            }

            blobs.insert(name.clone(), payload);
            packages.push(LockedPackage {
                name,
                version,
                sha256: pkg_sha,
                artifact_path,
                dependencies,
            });
        }

        if !cur.is_empty() {
            return Err(AirGapError::TrailingBytes);
        }

        let lockfile = ResolvedLockfile {
            schema_version,
            packages,
            lockfile_sha256,
        };
        if !lockfile.verify_integrity() {
            return Err(AirGapError::LockfileIntegrityFailed);
        }

        Ok(Self {
            lockfile,
            blobs,
            bundle_sha256: expected_bundle_sha,
        })
    }

    /// Re-verifies lockfile integrity, every contained blob digest, and the whole-bundle digest.
    pub fn verify(&self) -> Result<(), AirGapError> {
        if !self.lockfile.verify_integrity() {
            return Err(AirGapError::LockfileIntegrityFailed);
        }
        for pkg in &self.lockfile.packages {
            let Some(payload) = self.blobs.get(&pkg.name) else {
                return Err(AirGapError::MissingBlob {
                    package: pkg.name.clone(),
                });
            };
            let actual = sha256(payload);
            if actual != pkg.sha256 {
                return Err(AirGapError::BlobDigestMismatch {
                    package: pkg.name.clone(),
                    expected: pkg.sha256,
                    actual,
                });
            }
        }
        let body = encode_airgap_body(&self.lockfile, &self.blobs);
        let actual_bundle = sha256(&body);
        if actual_bundle != self.bundle_sha256 {
            return Err(AirGapError::BundleDigestMismatch {
                expected: self.bundle_sha256,
                actual: actual_bundle,
            });
        }
        Ok(())
    }

    /// Verifies the bundle and returns a content-addressed `sha256 -> blob` store map
    /// ready for offline `graft` or `hotswap` operations.
    pub fn import_into_store(&self) -> Result<BTreeMap<[u8; 32], Vec<u8>>, AirGapError> {
        self.verify()?;
        let mut store = BTreeMap::new();
        for pkg in &self.lockfile.packages {
            if let Some(blob) = self.blobs.get(&pkg.name) {
                store.insert(pkg.sha256, blob.clone());
            }
        }
        Ok(store)
    }
}

fn encode_airgap_body(
    lockfile: &ResolvedLockfile,
    blobs: &BTreeMap<String, Vec<u8>>,
) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&AIRGAP_MAGIC);
    out.extend_from_slice(&lockfile.schema_version.to_le_bytes());
    out.extend_from_slice(&lockfile.lockfile_sha256);
    out.extend_from_slice(&(lockfile.packages.len() as u32).to_le_bytes());

    for pkg in &lockfile.packages {
        push_str_u16(&mut out, &pkg.name);
        out.extend_from_slice(&pkg.version.major.to_le_bytes());
        out.extend_from_slice(&pkg.version.minor.to_le_bytes());
        out.extend_from_slice(&pkg.version.patch.to_le_bytes());
        push_str_u16(&mut out, &pkg.artifact_path);
        out.extend_from_slice(&pkg.sha256);

        out.extend_from_slice(&(pkg.dependencies.len() as u16).to_le_bytes());
        for (dep_name, dep_ver) in &pkg.dependencies {
            push_str_u16(&mut out, dep_name);
            out.extend_from_slice(&dep_ver.major.to_le_bytes());
            out.extend_from_slice(&dep_ver.minor.to_le_bytes());
            out.extend_from_slice(&dep_ver.patch.to_le_bytes());
        }

        let payload = blobs.get(&pkg.name).map(Vec::as_slice).unwrap_or(&[]);
        out.extend_from_slice(&(payload.len() as u64).to_le_bytes());
        out.extend_from_slice(payload);
    }

    out
}

fn push_str_u16(out: &mut Vec<u8>, s: &str) {
    let bytes = s.as_bytes();
    out.extend_from_slice(&(bytes.len() as u16).to_le_bytes());
    out.extend_from_slice(bytes);
}

struct ByteCursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> ByteCursor<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn is_empty(&self) -> bool {
        self.pos == self.data.len()
    }

    fn read_slice(&mut self, len: usize) -> Result<&'a [u8], AirGapError> {
        let end = self.pos.checked_add(len).ok_or(AirGapError::Truncated)?;
        if end > self.data.len() {
            return Err(AirGapError::Truncated);
        }
        let slice = &self.data[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn read_array<const N: usize>(&mut self) -> Result<[u8; N], AirGapError> {
        let slice = self.read_slice(N)?;
        let mut arr = [0u8; N];
        arr.copy_from_slice(slice);
        Ok(arr)
    }

    fn read_u16(&mut self) -> Result<u16, AirGapError> {
        Ok(u16::from_le_bytes(self.read_array::<2>()?))
    }

    fn read_u32(&mut self) -> Result<u32, AirGapError> {
        Ok(u32::from_le_bytes(self.read_array::<4>()?))
    }

    fn read_u64(&mut self) -> Result<u64, AirGapError> {
        Ok(u64::from_le_bytes(self.read_array::<8>()?))
    }

    fn read_str_u16(&mut self) -> Result<String, AirGapError> {
        let len = self.read_u16()? as usize;
        let bytes = self.read_slice(len)?;
        core::str::from_utf8(bytes)
            .map(ToString::to_string)
            .map_err(|_| AirGapError::InvalidUtf8)
    }
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn pure_rust_sha256_matches_nist_fips_180_4_vectors() {
        assert_eq!(
            hex_encode(&sha256(b"")),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            hex_encode(&sha256(b"abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            hex_encode(&sha256(
                b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"
            )),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );

        // Multi-chunk streaming produces identical digest to single-shot.
        let mut h = Sha256Hasher::new();
        h.update(b"abcdbcdecdefdefgefghfghighij");
        h.update(b"hijkijkljklmklmnlmnomnopnopq");
        assert_eq!(
            hex_encode(&h.finalize()),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn mirror_failover_quarantines_tampered_mirror_and_succeeds_on_secondary() {
        let good_blob = b"SEXPKG01-verified-kernel-graft-payload".to_vec();
        let bad_blob = b"SEXPKG01-tampered-evil-payload".to_vec();
        let expected = sha256(&good_blob);
        let bad_digest = sha256(&bad_blob);

        let mut pool = RegistryMirrorPool::new();
        pool.add_mirror(MirrorEndpoint::new("secondary", "https://m2.sexos.org", 10));
        pool.add_mirror(MirrorEndpoint::new("primary", "https://m1.sexos.org", 1));

        let result = pool
            .fetch_verified_blob("packages/silk-1.0.0.sexpkg", expected, |mirror, _path| {
                if mirror.id == "primary" {
                    Ok(bad_blob.clone())
                } else {
                    Ok(good_blob.clone())
                }
            })
            .expect("failover to secondary mirror should succeed");

        assert_eq!(result.mirror_id, "secondary");
        assert_eq!(result.digest, expected);
        assert_eq!(result.payload, good_blob);
        assert_eq!(result.attempts.len(), 2);
        assert_eq!(
            result.attempts[0],
            MirrorAttempt {
                mirror_id: String::from("primary"),
                outcome: MirrorAttemptOutcome::DigestMismatch { actual: bad_digest },
            }
        );
        assert_eq!(
            result.attempts[1],
            MirrorAttempt {
                mirror_id: String::from("secondary"),
                outcome: MirrorAttemptOutcome::Verified,
            }
        );

        // Primary must now be quarantined and skipped on subsequent fetches.
        let primary = pool.get("primary").unwrap();
        assert!(primary.is_quarantined());
        assert_eq!(primary.hash_mismatch_count, 1);
        assert_eq!(
            primary.status,
            MirrorStatus::Quarantined {
                reason: QuarantineReason::DigestMismatch {
                    expected,
                    actual: bad_digest,
                }
            }
        );

        let mut called_ids = Vec::new();
        let second = pool
            .fetch_verified_blob("packages/silk-1.0.0.sexpkg", expected, |mirror, _| {
                called_ids.push(mirror.id.clone());
                Ok(good_blob.clone())
            })
            .expect("second fetch should go straight to secondary");
        assert_eq!(called_ids, vec![String::from("secondary")]);
        assert_eq!(second.mirror_id, "secondary");
        assert_eq!(pool.get("secondary").unwrap().verified_fetches, 2);
    }

    #[test]
    fn mirror_failover_handles_timeouts_degrades_and_rehabilitates() {
        let blob = b"clean-hotswap-artifact".to_vec();
        let expected = sha256(&blob);

        let mut pool = RegistryMirrorPool::new();
        pool.add_mirror(MirrorEndpoint::new("eu-west", "https://eu.sexos.org", 0));
        pool.add_mirror(MirrorEndpoint::new("us-east", "https://us.sexos.org", 5));

        let res = pool
            .fetch_verified_blob("packages/term-2.1.0.sexpkg", expected, |mirror, _| {
                if mirror.id == "eu-west" {
                    Err(MirrorFetchError::Timeout)
                } else {
                    Ok(blob.clone())
                }
            })
            .expect("should fail over after timeout");

        assert_eq!(res.mirror_id, "us-east");
        let eu = pool.get("eu-west").unwrap();
        assert!(!eu.is_quarantined());
        assert_eq!(eu.timeout_count, 1);
        assert_eq!(
            eu.status,
            MirrorStatus::Degraded {
                consecutive_failures: 1
            }
        );

        // Once eu-west recovers, a successful verified fetch restores Healthy status.
        let res2 = pool
            .fetch_verified_blob("packages/term-2.1.0.sexpkg", expected, |_mirror, _| {
                Ok(blob.clone())
            })
            .expect("eu-west should recover");
        assert_eq!(res2.mirror_id, "eu-west");
        assert_eq!(pool.get("eu-west").unwrap().status, MirrorStatus::Healthy);
    }

    #[test]
    fn mirror_pool_reports_all_quarantined_and_rehabilitation() {
        let blob = b"good-pkg".to_vec();
        let expected = sha256(&blob);

        let mut pool = RegistryMirrorPool::new();
        pool.add_mirror(MirrorEndpoint::new("only-mirror", "https://m.sexos.org", 0));

        let err = pool
            .fetch_verified_blob("packages/a.sexpkg", expected, |_, _| {
                Ok(b"corrupted".to_vec())
            })
            .unwrap_err();
        assert!(matches!(err, MirrorPoolError::AllMirrorsExhausted { .. }));

        // Subsequent fetch sees all mirrors quarantined without invoking fetcher.
        let err2 = pool
            .fetch_verified_blob("packages/a.sexpkg", expected, |_, _| {
                panic!("quarantined mirror must not be queried");
            })
            .unwrap_err();
        assert_eq!(err2, MirrorPoolError::AllMirrorsQuarantined);

        // Operator rehabilitates mirror after hotswap.
        assert!(pool.rehabilitate_mirror("only-mirror"));
        let ok = pool
            .fetch_verified_blob("packages/a.sexpkg", expected, |_, _| Ok(blob.clone()))
            .expect("rehabilitated mirror should serve verified blob");
        assert_eq!(ok.payload, blob);
    }

    #[test]
    fn semver_parsing_and_ordering() {
        let v1 = SemVer::parse("1.2.3").unwrap();
        let v2 = SemVer::parse("1.10.0").unwrap();
        let v3 = SemVer::parse("2.0.0").unwrap();
        assert!(v1 < v2);
        assert!(v2 < v3);
        assert_eq!(v1.to_string(), "1.2.3");

        assert!(SemVer::parse("").is_err());
        assert!(SemVer::parse("1.2").is_err());
        assert!(SemVer::parse("1.2.3.4").is_err());
        assert!(SemVer::parse("1.a.3").is_err());
    }

    #[test]
    fn version_req_caret_tilde_gte_exact_and_compound_ranges() {
        // Caret >= 1.0.0
        let caret = VersionReq::parse("^1.2.3").unwrap();
        assert!(!caret.matches(SemVer::new(1, 2, 2)));
        assert!(caret.matches(SemVer::new(1, 2, 3)));
        assert!(caret.matches(SemVer::new(1, 9, 0)));
        assert!(!caret.matches(SemVer::new(2, 0, 0)));

        // Caret 0.x.y and 0.0.z
        let caret_zero_minor = VersionReq::parse("^0.3.1").unwrap();
        assert!(!caret_zero_minor.matches(SemVer::new(0, 3, 0)));
        assert!(caret_zero_minor.matches(SemVer::new(0, 3, 1)));
        assert!(caret_zero_minor.matches(SemVer::new(0, 3, 9)));
        assert!(!caret_zero_minor.matches(SemVer::new(0, 4, 0)));

        let caret_zero_patch = VersionReq::parse("^0.0.4").unwrap();
        assert!(caret_zero_patch.matches(SemVer::new(0, 0, 4)));
        assert!(!caret_zero_patch.matches(SemVer::new(0, 0, 5)));

        // Tilde
        let tilde = VersionReq::parse("~1.4.2").unwrap();
        assert!(!tilde.matches(SemVer::new(1, 4, 1)));
        assert!(tilde.matches(SemVer::new(1, 4, 2)));
        assert!(tilde.matches(SemVer::new(1, 4, 99)));
        assert!(!tilde.matches(SemVer::new(1, 5, 0)));

        // Compound >= and <
        let range = VersionReq::parse(">=1.2.0, <1.5.0").unwrap();
        assert!(!range.matches(SemVer::new(1, 1, 9)));
        assert!(range.matches(SemVer::new(1, 2, 0)));
        assert!(range.matches(SemVer::new(1, 4, 8)));
        assert!(!range.matches(SemVer::new(1, 5, 0)));

        // Exact =
        let exact = VersionReq::parse("=2.0.1").unwrap();
        assert!(exact.matches(SemVer::new(2, 0, 1)));
        assert!(!exact.matches(SemVer::new(2, 0, 2)));
    }

    #[test]
    fn deterministic_diamond_dependency_resolution_with_backtracking() {
        let mut idx = RegistryIndex::new();

        // Package `z` constrains `c` to <1.2.0 while `a` allows ^1.0.0.
        // Because `c` sorts before `z`, the solver first tries `c 1.2.0`, hits
        // `z`'s constraint, backtracks to `c 1.1.0`, and succeeds deterministically.
        idx.publish(
            PackageManifest::new("a", SemVer::new(1, 0, 0), sha256(b"a-1.0.0"))
                .with_dep(DependencySpec::parse("c", "^1.0.0").unwrap()),
        );
        idx.publish(
            PackageManifest::new("z", SemVer::new(1, 0, 0), sha256(b"z-1.0.0"))
                .with_dep(DependencySpec::parse("c", ">=1.0.0, <1.2.0").unwrap()),
        );
        idx.publish(PackageManifest::new(
            "c",
            SemVer::new(1, 2, 0),
            sha256(b"c-1.2.0"),
        ));
        idx.publish(PackageManifest::new(
            "c",
            SemVer::new(1, 1, 0),
            sha256(b"c-1.1.0"),
        ));
        idx.publish(PackageManifest::new(
            "c",
            SemVer::new(1, 0, 0),
            sha256(b"c-1.0.0"),
        ));

        let roots_ab = vec![
            DependencySpec::parse("a", "^1.0.0").unwrap(),
            DependencySpec::parse("z", "^1.0.0").unwrap(),
        ];
        let roots_ba = vec![
            DependencySpec::parse("z", "^1.0.0").unwrap(),
            DependencySpec::parse("a", "^1.0.0").unwrap(),
        ];

        let lock1 = idx.resolve(&roots_ab).expect("diamond should resolve");
        let lock2 = idx.resolve(&roots_ba).expect("reversed roots should resolve");

        assert_eq!(lock1, lock2);
        assert!(lock1.verify_integrity());
        assert_eq!(lock1.get("c").unwrap().version, SemVer::new(1, 1, 0));
        assert_eq!(lock1.get("c").unwrap().sha256, sha256(b"c-1.1.0"));
        assert_eq!(lock1.to_canonical_text(), lock2.to_canonical_text());
    }

    #[test]
    fn diamond_conflict_is_detected_and_reported() {
        let mut idx = RegistryIndex::new();
        idx.publish(
            PackageManifest::new("alpha", SemVer::new(1, 0, 0), sha256(b"alpha"))
                .with_dep(DependencySpec::parse("crypto", "^1.0.0").unwrap()),
        );
        idx.publish(
            PackageManifest::new("beta", SemVer::new(1, 0, 0), sha256(b"beta"))
                .with_dep(DependencySpec::parse("crypto", "^2.0.0").unwrap()),
        );
        idx.publish(PackageManifest::new(
            "crypto",
            SemVer::new(1, 4, 0),
            sha256(b"crypto-1.4.0"),
        ));
        idx.publish(PackageManifest::new(
            "crypto",
            SemVer::new(2, 0, 0),
            sha256(b"crypto-2.0.0"),
        ));

        let err = idx
            .resolve(&[
                DependencySpec::parse("alpha", "^1.0.0").unwrap(),
                DependencySpec::parse("beta", "^1.0.0").unwrap(),
            ])
            .unwrap_err();

        match err {
            ResolveError::DiamondConflict { name, constraints } => {
                assert_eq!(name, "crypto");
                assert!(constraints.len() >= 2);
            }
            other => panic!("expected DiamondConflict, got {other:?}"),
        }
    }

    #[test]
    fn cyclic_selection_backtracks_to_an_acyclic_version() {
        // a@2 -> b -> a is a cycle, but a@1 has no dependencies and satisfies
        // the root, so resolution must fall back to it.
        let mut idx = RegistryIndex::new();
        idx.publish(PackageManifest::new("a", SemVer::new(1, 0, 0), sha256(b"a-1")));
        idx.publish(
            PackageManifest::new("a", SemVer::new(2, 0, 0), sha256(b"a-2"))
                .with_dep(DependencySpec::parse("b", "^1.0.0").unwrap()),
        );
        idx.publish(
            PackageManifest::new("b", SemVer::new(1, 0, 0), sha256(b"b-1"))
                .with_dep(DependencySpec::parse("a", ">=1.0.0").unwrap()),
        );
        let lock = idx
            .resolve(&[DependencySpec::parse("a", ">=1.0.0").unwrap()])
            .unwrap();
        assert_eq!(lock.get("a").unwrap().version, SemVer::new(1, 0, 0));
        assert!(lock.get("b").is_none());
    }

    #[test]
    fn dependency_cycle_is_detected() {
        let mut idx = RegistryIndex::new();
        idx.publish(
            PackageManifest::new("pkg-a", SemVer::new(1, 0, 0), sha256(b"a"))
                .with_dep(DependencySpec::parse("pkg-b", "^1.0.0").unwrap()),
        );
        idx.publish(
            PackageManifest::new("pkg-b", SemVer::new(1, 0, 0), sha256(b"b"))
                .with_dep(DependencySpec::parse("pkg-c", "^1.0.0").unwrap()),
        );
        idx.publish(
            PackageManifest::new("pkg-c", SemVer::new(1, 0, 0), sha256(b"c"))
                .with_dep(DependencySpec::parse("pkg-a", "^1.0.0").unwrap()),
        );

        let err = idx
            .resolve(&[DependencySpec::parse("pkg-a", "^1.0.0").unwrap()])
            .unwrap_err();

        assert_eq!(
            err,
            ResolveError::CycleDetected {
                cycle: vec![
                    String::from("pkg-a"),
                    String::from("pkg-b"),
                    String::from("pkg-c"),
                    String::from("pkg-a"),
                ]
            }
        );
    }

    #[test]
    fn yanked_versions_are_skipped_during_resolution() {
        let mut idx = RegistryIndex::new();
        idx.publish(
            PackageManifest::new("netstack", SemVer::new(1, 2, 0), sha256(b"net-1.2.0"))
                .with_yanked(true),
        );
        idx.publish(PackageManifest::new(
            "netstack",
            SemVer::new(1, 1, 5),
            sha256(b"net-1.1.5"),
        ));

        let lock = idx
            .resolve(&[DependencySpec::parse("netstack", "^1.0.0").unwrap()])
            .expect("should select non-yanked 1.1.5");
        assert_eq!(lock.get("netstack").unwrap().version, SemVer::new(1, 1, 5));
    }

    #[test]
    fn airgap_bundle_export_serialize_verify_and_import_round_trip() {
        let core_blob = b"SEXPKG01-core-lib-bytes-0123456789".to_vec();
        let app_blob = b"SEXPKG01-silk-browser-bytes-abcdef".to_vec();

        let mut idx = RegistryIndex::new();
        idx.publish(PackageManifest::new(
            "core-lib",
            SemVer::new(0, 4, 2),
            sha256(&core_blob),
        ));
        idx.publish(
            PackageManifest::new("silk-browser", SemVer::new(2, 1, 0), sha256(&app_blob))
                .with_dep(DependencySpec::parse("core-lib", "^0.4.0").unwrap()),
        );

        let lockfile = idx
            .resolve(&[DependencySpec::parse("silk-browser", "^2.0.0").unwrap()])
            .expect("resolve should succeed");

        let mut blobs = BTreeMap::new();
        blobs.insert(String::from("core-lib"), core_blob.clone());
        blobs.insert(String::from("silk-browser"), app_blob.clone());

        let bundle = AirGapBundle::export(lockfile.clone(), &blobs).expect("export should succeed");
        bundle.verify().expect("bundle should verify");

        let wire = bundle.to_bytes();
        let imported = AirGapBundle::from_bytes(&wire).expect("from_bytes should succeed");
        assert_eq!(imported, bundle);

        let store = imported
            .import_into_store()
            .expect("import_into_store should succeed");
        assert_eq!(store.len(), 2);
        assert_eq!(store.get(&sha256(&core_blob)), Some(&core_blob));
        assert_eq!(store.get(&sha256(&app_blob)), Some(&app_blob));
    }

    #[test]
    fn airgap_bundle_rejects_tampered_bytes_and_mismatched_blobs() {
        let blob = b"SEXPKG01-trusted-binary".to_vec();
        let mut idx = RegistryIndex::new();
        idx.publish(PackageManifest::new(
            "audit-tool",
            SemVer::new(1, 0, 0),
            sha256(&blob),
        ));
        let lockfile = idx
            .resolve(&[DependencySpec::parse("audit-tool", "=1.0.0").unwrap()])
            .unwrap();

        // Exporting with a wrong blob fails immediately.
        let mut wrong_blobs = BTreeMap::new();
        wrong_blobs.insert(String::from("audit-tool"), b"evil-binary".to_vec());
        assert!(matches!(
            AirGapBundle::export(lockfile.clone(), &wrong_blobs),
            Err(AirGapError::BlobDigestMismatch { .. })
        ));

        // Flipping a single bit in the serialized wire format is caught on import.
        let mut good_blobs = BTreeMap::new();
        good_blobs.insert(String::from("audit-tool"), blob);
        let bundle = AirGapBundle::export(lockfile, &good_blobs).unwrap();
        let mut corrupted_wire = bundle.to_bytes();
        let mid = corrupted_wire.len() / 2;
        corrupted_wire[mid] ^= 0x01;

        assert!(matches!(
            AirGapBundle::from_bytes(&corrupted_wire),
            Err(AirGapError::BundleDigestMismatch { .. })
        ));
    }
}
