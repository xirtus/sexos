// SPDX-License-Identifier: GPL-3.0-only
//! Distributed Splicy / Polyamour Render-Offload RPC over X9.
//!
//! `#![no_std]` + `alloc` zero-panic distributed render coordinator providing:
//! - Job manifest (`RenderJobSpec`) with binary X9 wire framing (`"SXRO"` + `SXP9` wrapper)
//! - Chunk work-stealing dispatcher (`OffloadScheduler`)
//! - Worker heartbeat monitoring and timeout reassignment (`reap_stale_workers`)
//! - Pure-Rust `#![no_std]` SHA-256 and 64-bit FNV-1a chunk digest verification (`ChunkDigest`)
//! - Real-time job progress aggregation (`JobProgress`)

extern crate alloc;

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

#[cfg(not(test))]
use crate::x9_proto::{
    decode_frame as sxp_decode_frame, encode_frame as sxp_encode_frame, fnv1a64, FrameFlags,
    FrameHeader, X9Error, FRAME_HEADER_LEN,
};

#[cfg(test)]
#[allow(dead_code)]
#[path = "x9_proto.rs"]
mod x9_proto;

#[cfg(test)]
use x9_proto::{
    decode_frame as sxp_decode_frame, encode_frame as sxp_encode_frame, fnv1a64, FrameFlags,
    FrameHeader, X9Error, FRAME_HEADER_LEN,
};

/// Wire magic for render-offload job manifests (`"SXRO"`).
pub const OFFLOAD_MAGIC: [u8; 4] = *b"SXRO";
/// Wire version for render-offload RPC.
pub const OFFLOAD_VERSION: u16 = 1;
/// Exact encoded byte length of [`RenderJobSpec`].
pub const RENDER_JOB_SPEC_LEN: usize = 76;
/// Maximum chunks permitted in a single render job.
pub const MAX_JOB_CHUNKS: u32 = 65_536;

/// Errors returned by the render-offload scheduler and wire codec.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OffloadError {
    Truncated,
    BufferTooSmall,
    InvalidMagic,
    UnsupportedVersion(u16),
    InvalidEngine(u8),
    InvalidDigestAlgo(u8),
    InvalidJobSpec,
    DuplicateJob(u64),
    DuplicateWorker(u32),
    UnknownJob(u64),
    UnknownWorker(u32),
    InvalidChunkIndex(u32),
    DigestMismatch,
    WorkerNotAssigned,
    LengthOverflow,
    X9(X9Error),
}

impl From<X9Error> for OffloadError {
    fn from(e: X9Error) -> Self {
        Self::X9(e)
    }
}

// ============================================================================
// Pure-Rust #![no_std] SHA-256 (FIPS 180-4) + FNV-1a Chunk Digest
// ============================================================================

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

const SHA256_H0: [u32; 8] = [
    0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
];

fn sha256_compress(state: &mut [u32; 8], block: &[u8; 64]) {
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

    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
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

    state[0] = state[0].wrapping_add(a);
    state[1] = state[1].wrapping_add(b);
    state[2] = state[2].wrapping_add(c);
    state[3] = state[3].wrapping_add(d);
    state[4] = state[4].wrapping_add(e);
    state[5] = state[5].wrapping_add(f);
    state[6] = state[6].wrapping_add(g);
    state[7] = state[7].wrapping_add(h);
}

/// Computes the canonical FIPS 180-4 SHA-256 digest of `data`.
pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut state = SHA256_H0;
    let mut chunks = data.chunks_exact(64);
    for chunk in chunks.by_ref() {
        let mut block = [0u8; 64];
        block.copy_from_slice(chunk);
        sha256_compress(&mut state, &block);
    }

    let rem = chunks.remainder();
    let mut tail = [0u8; 64];
    tail[..rem.len()].copy_from_slice(rem);
    tail[rem.len()] = 0x80;

    let bit_len = (data.len() as u64).wrapping_mul(8);
    if rem.len() >= 56 {
        sha256_compress(&mut state, &tail);
        tail = [0u8; 64];
    }
    tail[56..64].copy_from_slice(&bit_len.to_be_bytes());
    sha256_compress(&mut state, &tail);

    let mut out = [0u8; 32];
    for i in 0..8 {
        out[i * 4..i * 4 + 4].copy_from_slice(&state[i].to_be_bytes());
    }
    out
}

/// Target SexOS rendering engine for a distributed offload job.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum RenderEngine {
    /// Splicy 2D timeline / video compositing engine.
    Splicy = 1,
    /// Polyamour 3D PBR / raytraced scene engine.
    Polyamour = 2,
}

impl RenderEngine {
    pub const fn from_u8(raw: u8) -> Result<Self, OffloadError> {
        match raw {
            1 => Ok(Self::Splicy),
            2 => Ok(Self::Polyamour),
            other => Err(OffloadError::InvalidEngine(other)),
        }
    }
}

/// Digest verification policy for completed render chunks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum DigestAlgorithm {
    Fnv1a64 = 1,
    Sha256 = 2,
    Both = 3,
}

impl DigestAlgorithm {
    pub const fn from_u8(raw: u8) -> Result<Self, OffloadError> {
        match raw {
            1 => Ok(Self::Fnv1a64),
            2 => Ok(Self::Sha256),
            3 => Ok(Self::Both),
            other => Err(OffloadError::InvalidDigestAlgo(other)),
        }
    }
}

/// Dual FNV-1a + SHA-256 chunk integrity digest.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ChunkDigest {
    pub fnv1a64: u64,
    pub sha256: [u8; 32],
}

impl ChunkDigest {
    pub fn compute(data: &[u8]) -> Self {
        Self {
            fnv1a64: fnv1a64(data),
            sha256: sha256(data),
        }
    }

    pub fn verify(&self, data: &[u8], algo: DigestAlgorithm) -> bool {
        match algo {
            DigestAlgorithm::Fnv1a64 => fnv1a64(data) == self.fnv1a64,
            DigestAlgorithm::Sha256 => sha256(data) == self.sha256,
            DigestAlgorithm::Both => fnv1a64(data) == self.fnv1a64 && sha256(data) == self.sha256,
        }
    }
}

/// Distributed render job manifest transmitted over X9.
///
/// Wire layout (76 bytes, little-endian):
/// - `[0..4]`:   `OFFLOAD_MAGIC` (`"SXRO"`)
/// - `[4..6]`:   `OFFLOAD_VERSION` (`1`)
/// - `[6]`:      `engine` ([`RenderEngine`])
/// - `[7]`:      `digest_algo` ([`DigestAlgorithm`])
/// - `[8..16]`:  `job_id: u64`
/// - `[16..48]`: `scene_hash: [u8; 32]`
/// - `[48..50]`: `width: u16`
/// - `[50..52]`: `height: u16`
/// - `[52..56]`: `total_chunks: u32`
/// - `[56..60]`: `frame_start: u32`
/// - `[60..64]`: `frame_count: u32`
/// - `[64..72]`: `chunk_timeout_ms: u64`
/// - `[72]`:     `max_retries: u8`
/// - `[73..76]`: `reserved: [u8; 3]` (must be zero)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RenderJobSpec {
    pub job_id: u64,
    pub engine: RenderEngine,
    pub digest_algo: DigestAlgorithm,
    pub scene_hash: [u8; 32],
    pub width: u16,
    pub height: u16,
    pub total_chunks: u32,
    pub frame_start: u32,
    pub frame_count: u32,
    pub chunk_timeout_ms: u64,
    pub max_retries: u8,
}

impl RenderJobSpec {
    pub fn validate(&self) -> Result<(), OffloadError> {
        if self.width == 0
            || self.height == 0
            || self.total_chunks == 0
            || self.total_chunks > MAX_JOB_CHUNKS
            || self.frame_count == 0
            || self.chunk_timeout_ms == 0
            || self.max_retries == 0
        {
            return Err(OffloadError::InvalidJobSpec);
        }
        Ok(())
    }

    pub fn encode(&self, out: &mut [u8]) -> Result<usize, OffloadError> {
        self.validate()?;
        if out.len() < RENDER_JOB_SPEC_LEN {
            return Err(OffloadError::BufferTooSmall);
        }
        out[0..4].copy_from_slice(&OFFLOAD_MAGIC);
        out[4..6].copy_from_slice(&OFFLOAD_VERSION.to_le_bytes());
        out[6] = self.engine as u8;
        out[7] = self.digest_algo as u8;
        out[8..16].copy_from_slice(&self.job_id.to_le_bytes());
        out[16..48].copy_from_slice(&self.scene_hash);
        out[48..50].copy_from_slice(&self.width.to_le_bytes());
        out[50..52].copy_from_slice(&self.height.to_le_bytes());
        out[52..56].copy_from_slice(&self.total_chunks.to_le_bytes());
        out[56..60].copy_from_slice(&self.frame_start.to_le_bytes());
        out[60..64].copy_from_slice(&self.frame_count.to_le_bytes());
        out[64..72].copy_from_slice(&self.chunk_timeout_ms.to_le_bytes());
        out[72] = self.max_retries;
        out[73..76].copy_from_slice(&[0u8; 3]);
        Ok(RENDER_JOB_SPEC_LEN)
    }

    pub fn decode(buf: &[u8]) -> Result<Self, OffloadError> {
        if buf.len() < RENDER_JOB_SPEC_LEN {
            return Err(OffloadError::Truncated);
        }
        if buf[0..4] != OFFLOAD_MAGIC {
            return Err(OffloadError::InvalidMagic);
        }
        let version = u16::from_le_bytes([buf[4], buf[5]]);
        if version != OFFLOAD_VERSION {
            return Err(OffloadError::UnsupportedVersion(version));
        }
        let engine = RenderEngine::from_u8(buf[6])?;
        let digest_algo = DigestAlgorithm::from_u8(buf[7])?;
        let job_id = u64::from_le_bytes([
            buf[8], buf[9], buf[10], buf[11], buf[12], buf[13], buf[14], buf[15],
        ]);
        let mut scene_hash = [0u8; 32];
        scene_hash.copy_from_slice(&buf[16..48]);
        let width = u16::from_le_bytes([buf[48], buf[49]]);
        let height = u16::from_le_bytes([buf[50], buf[51]]);
        let total_chunks = u32::from_le_bytes([buf[52], buf[53], buf[54], buf[55]]);
        let frame_start = u32::from_le_bytes([buf[56], buf[57], buf[58], buf[59]]);
        let frame_count = u32::from_le_bytes([buf[60], buf[61], buf[62], buf[63]]);
        let chunk_timeout_ms = u64::from_le_bytes([
            buf[64], buf[65], buf[66], buf[67], buf[68], buf[69], buf[70], buf[71],
        ]);
        let max_retries = buf[72];
        if buf[73..76] != [0, 0, 0] {
            return Err(OffloadError::InvalidJobSpec);
        }
        let spec = Self {
            job_id,
            engine,
            digest_algo,
            scene_hash,
            width,
            height,
            total_chunks,
            frame_start,
            frame_count,
            chunk_timeout_ms,
            max_retries,
        };
        spec.validate()?;
        Ok(spec)
    }

    /// Wraps this job manifest in a canonical `SXP9` frame.
    pub fn encode_sxp_frame(&self, seq: u32, stream_id: u32) -> Result<Vec<u8>, OffloadError> {
        let mut payload = [0u8; RENDER_JOB_SPEC_LEN];
        self.encode(&mut payload)?;
        let mut wire = vec![0u8; FRAME_HEADER_LEN + RENDER_JOB_SPEC_LEN];
        let n = sxp_encode_frame(FrameFlags::EMPTY, seq, stream_id, &payload, &mut wire)?;
        wire.truncate(n);
        Ok(wire)
    }

    /// Decodes a [`RenderJobSpec`] from an `SXP9` frame.
    pub fn decode_sxp_frame(wire: &[u8]) -> Result<(FrameHeader, Self, usize), OffloadError> {
        let (hdr, payload, consumed) = sxp_decode_frame(wire)?;
        let spec = Self::decode(payload)?;
        Ok((hdr, spec, consumed))
    }
}

// ============================================================================
// Work-Stealing Offload Scheduler, Heartbeat Failover & Progress Aggregation
// ============================================================================

/// Execution state of a single render chunk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChunkState {
    Pending {
        attempts: u8,
    },
    Assigned {
        worker_id: u32,
        assigned_at_ms: u64,
        attempts: u8,
    },
    Completed {
        worker_id: u32,
        digest: ChunkDigest,
        output_bytes: u32,
        completed_at_ms: u64,
    },
    Failed {
        attempts: u8,
    },
}

/// Registered remote render worker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkerInfo {
    pub worker_id: u32,
    pub name: String,
    pub capacity: u16,
    pub active_chunks: u16,
    pub last_heartbeat_ms: u64,
    pub alive: bool,
    pub completed_chunks: u32,
    pub failed_chunks: u32,
}

/// Assignment issued to a worker by [`OffloadScheduler::dispatch_next`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChunkAssignment {
    pub job_id: u64,
    pub chunk_index: u32,
    pub worker_id: u32,
    pub attempt: u8,
    pub stolen_from: Option<u32>,
}

/// Record emitted when a chunk is reclaimed from a timed-out or dead worker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReassignedChunk {
    pub job_id: u64,
    pub chunk_index: u32,
    pub previous_worker_id: u32,
    pub permanently_failed: bool,
}

/// Aggregated progress snapshot for a distributed render job.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JobProgress {
    pub job_id: u64,
    pub total_chunks: u32,
    pub pending_chunks: u32,
    pub assigned_chunks: u32,
    pub completed_chunks: u32,
    pub failed_chunks: u32,
    /// Completion percentage in hundredths of a percent (`0..=10_000`, e.g. `5000` = 50.00%).
    pub percent_x100: u16,
    pub total_output_bytes: u64,
    pub is_complete: bool,
}

struct TrackedJob {
    spec: RenderJobSpec,
    chunks: Vec<ChunkState>,
}

/// Work-stealing distributed render scheduler with heartbeat failover and
/// cryptographic/FNV-1a chunk digest verification.
#[derive(Default)]
pub struct OffloadScheduler {
    workers: Vec<WorkerInfo>,
    jobs: Vec<TrackedJob>,
}

impl OffloadScheduler {
    pub const fn new() -> Self {
        Self {
            workers: Vec::new(),
            jobs: Vec::new(),
        }
    }

    pub fn register_worker(
        &mut self,
        worker_id: u32,
        name: &str,
        capacity: u16,
        now_ms: u64,
    ) -> Result<(), OffloadError> {
        if self.workers.iter().any(|w| w.worker_id == worker_id) {
            return Err(OffloadError::DuplicateWorker(worker_id));
        }
        self.workers.push(WorkerInfo {
            worker_id,
            name: String::from(name),
            capacity: capacity.max(1),
            active_chunks: 0,
            last_heartbeat_ms: now_ms,
            alive: true,
            completed_chunks: 0,
            failed_chunks: 0,
        });
        Ok(())
    }

    pub fn heartbeat(&mut self, worker_id: u32, now_ms: u64) -> Result<(), OffloadError> {
        let worker = self
            .workers
            .iter_mut()
            .find(|w| w.worker_id == worker_id)
            .ok_or(OffloadError::UnknownWorker(worker_id))?;
        worker.last_heartbeat_ms = now_ms;
        worker.alive = true;
        Ok(())
    }

    pub fn worker_info(&self, worker_id: u32) -> Option<&WorkerInfo> {
        self.workers.iter().find(|w| w.worker_id == worker_id)
    }

    pub fn submit_job(&mut self, spec: RenderJobSpec) -> Result<(), OffloadError> {
        spec.validate()?;
        if self.jobs.iter().any(|j| j.spec.job_id == spec.job_id) {
            return Err(OffloadError::DuplicateJob(spec.job_id));
        }
        let chunks = vec![ChunkState::Pending { attempts: 0 }; spec.total_chunks as usize];
        self.jobs.push(TrackedJob { spec, chunks });
        Ok(())
    }

    /// Dispatches the next chunk to `worker_id`.
    ///
    /// 1. Prefers unassigned `Pending` chunks in FIFO order.
    /// 2. If no `Pending` chunks remain and this worker is idle (`active_chunks == 0`),
    ///    performs **work-stealing** from an overloaded or slow worker whose chunk has
    ///    been in-flight for at least half of `chunk_timeout_ms` (or from any worker
    ///    holding >1 active chunk).
    pub fn dispatch_next(&mut self, worker_id: u32, now_ms: u64) -> Option<ChunkAssignment> {
        let w_idx = self
            .workers
            .iter()
            .position(|w| w.worker_id == worker_id && w.alive)?;
        if self.workers[w_idx].active_chunks >= self.workers[w_idx].capacity {
            return None;
        }

        // Phase 1: Claim a Pending chunk.
        for job in &mut self.jobs {
            for (idx, chunk) in job.chunks.iter_mut().enumerate() {
                if let ChunkState::Pending { attempts } = *chunk {
                    let next_attempt = attempts.saturating_add(1);
                    *chunk = ChunkState::Assigned {
                        worker_id,
                        assigned_at_ms: now_ms,
                        attempts: next_attempt,
                    };
                    self.workers[w_idx].active_chunks =
                        self.workers[w_idx].active_chunks.saturating_add(1);
                    return Some(ChunkAssignment {
                        job_id: job.spec.job_id,
                        chunk_index: idx as u32,
                        worker_id,
                        attempt: next_attempt,
                        stolen_from: None,
                    });
                }
            }
        }

        // Phase 2: Work-stealing when this worker is completely idle.
        if self.workers[w_idx].active_chunks > 0 {
            return None;
        }

        for job in &mut self.jobs {
            let half_timeout = job.spec.chunk_timeout_ms / 2;
            let max_retries = job.spec.max_retries;
            for (idx, chunk) in job.chunks.iter_mut().enumerate() {
                if let ChunkState::Assigned {
                    worker_id: victim_id,
                    assigned_at_ms,
                    attempts,
                } = *chunk
                {
                    if victim_id == worker_id || attempts >= max_retries {
                        continue;
                    }
                    let victim_load = self
                        .workers
                        .iter()
                        .find(|w| w.worker_id == victim_id)
                        .map(|w| w.active_chunks)
                        .unwrap_or(0);
                    let elapsed = now_ms.saturating_sub(assigned_at_ms);
                    if victim_load > 1 || elapsed >= half_timeout {
                        let next_attempt = attempts.saturating_add(1);
                        *chunk = ChunkState::Assigned {
                            worker_id,
                            assigned_at_ms: now_ms,
                            attempts: next_attempt,
                        };
                        if let Some(victim) =
                            self.workers.iter_mut().find(|w| w.worker_id == victim_id)
                        {
                            victim.active_chunks = victim.active_chunks.saturating_sub(1);
                        }
                        self.workers[w_idx].active_chunks =
                            self.workers[w_idx].active_chunks.saturating_add(1);
                        return Some(ChunkAssignment {
                            job_id: job.spec.job_id,
                            chunk_index: idx as u32,
                            worker_id,
                            attempt: next_attempt,
                            stolen_from: Some(victim_id),
                        });
                    }
                }
            }
        }

        None
    }

    /// Marks stale workers dead and reclaims chunks whose worker died or whose
    /// in-flight duration exceeded `spec.chunk_timeout_ms`.
    pub fn reap_stale_workers(
        &mut self,
        now_ms: u64,
        heartbeat_timeout_ms: u64,
    ) -> Vec<ReassignedChunk> {
        for w in &mut self.workers {
            if w.alive && now_ms.saturating_sub(w.last_heartbeat_ms) > heartbeat_timeout_ms {
                w.alive = false;
            }
        }

        let mut reclaimed = Vec::new();
        for job in &mut self.jobs {
            let timeout = job.spec.chunk_timeout_ms;
            let max_retries = job.spec.max_retries;
            for (idx, chunk) in job.chunks.iter_mut().enumerate() {
                if let ChunkState::Assigned {
                    worker_id,
                    assigned_at_ms,
                    attempts,
                } = *chunk
                {
                    let worker_alive = self
                        .workers
                        .iter()
                        .find(|w| w.worker_id == worker_id)
                        .is_some_and(|w| w.alive);
                    let timed_out = now_ms.saturating_sub(assigned_at_ms) > timeout;
                    if !worker_alive || timed_out {
                        if let Some(w) = self.workers.iter_mut().find(|w| w.worker_id == worker_id) {
                            w.active_chunks = w.active_chunks.saturating_sub(1);
                            w.failed_chunks = w.failed_chunks.saturating_add(1);
                        }
                        let permanently_failed = attempts >= max_retries;
                        if permanently_failed {
                            *chunk = ChunkState::Failed { attempts };
                        } else {
                            *chunk = ChunkState::Pending { attempts };
                        }
                        reclaimed.push(ReassignedChunk {
                            job_id: job.spec.job_id,
                            chunk_index: idx as u32,
                            previous_worker_id: worker_id,
                            permanently_failed,
                        });
                    }
                }
            }
        }
        reclaimed
    }

    /// Submits a completed chunk payload from `worker_id` after verifying its
    /// SHA-256 / FNV-1a digest against the job's [`DigestAlgorithm`].
    pub fn complete_chunk(
        &mut self,
        worker_id: u32,
        job_id: u64,
        chunk_index: u32,
        payload: &[u8],
        claimed_digest: ChunkDigest,
        now_ms: u64,
    ) -> Result<(), OffloadError> {
        let job = self
            .jobs
            .iter_mut()
            .find(|j| j.spec.job_id == job_id)
            .ok_or(OffloadError::UnknownJob(job_id))?;
        let chunk = job
            .chunks
            .get_mut(chunk_index as usize)
            .ok_or(OffloadError::InvalidChunkIndex(chunk_index))?;

        let (assigned_worker, attempts) = match *chunk {
            ChunkState::Assigned {
                worker_id: w,
                attempts,
                ..
            } => (w, attempts),
            _ => return Err(OffloadError::WorkerNotAssigned),
        };
        if assigned_worker != worker_id {
            return Err(OffloadError::WorkerNotAssigned);
        }

        if let Some(w) = self.workers.iter_mut().find(|w| w.worker_id == worker_id) {
            w.active_chunks = w.active_chunks.saturating_sub(1);
            w.last_heartbeat_ms = now_ms;
        }

        if !claimed_digest.verify(payload, job.spec.digest_algo) {
            if let Some(w) = self.workers.iter_mut().find(|w| w.worker_id == worker_id) {
                w.failed_chunks = w.failed_chunks.saturating_add(1);
            }
            if attempts >= job.spec.max_retries {
                *chunk = ChunkState::Failed { attempts };
            } else {
                *chunk = ChunkState::Pending { attempts };
            }
            return Err(OffloadError::DigestMismatch);
        }

        *chunk = ChunkState::Completed {
            worker_id,
            digest: claimed_digest,
            output_bytes: payload.len().min(u32::MAX as usize) as u32,
            completed_at_ms: now_ms,
        };
        if let Some(w) = self.workers.iter_mut().find(|w| w.worker_id == worker_id) {
            w.completed_chunks = w.completed_chunks.saturating_add(1);
        }
        Ok(())
    }

    /// Aggregates progress metrics for `job_id`.
    pub fn job_progress(&self, job_id: u64) -> Option<JobProgress> {
        let job = self.jobs.iter().find(|j| j.spec.job_id == job_id)?;
        let total = job.spec.total_chunks;
        let mut pending = 0u32;
        let mut assigned = 0u32;
        let mut completed = 0u32;
        let mut failed = 0u32;
        let mut total_output_bytes = 0u64;

        for c in &job.chunks {
            match *c {
                ChunkState::Pending { .. } => pending += 1,
                ChunkState::Assigned { .. } => assigned += 1,
                ChunkState::Completed { output_bytes, .. } => {
                    completed += 1;
                    total_output_bytes = total_output_bytes.saturating_add(output_bytes as u64);
                }
                ChunkState::Failed { .. } => failed += 1,
            }
        }

        let percent_x100 = if total == 0 {
            10_000
        } else {
            (((completed as u64) * 10_000) / (total as u64)) as u16
        };
        let is_complete = pending == 0 && assigned == 0;

        Some(JobProgress {
            job_id,
            total_chunks: total,
            pending_chunks: pending,
            assigned_chunks: assigned,
            completed_chunks: completed,
            failed_chunks: failed,
            percent_x100,
            total_output_bytes,
            is_complete,
        })
    }
}

const _: () = assert!(RENDER_JOB_SPEC_LEN == 76);

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_job(job_id: u64, total_chunks: u32) -> RenderJobSpec {
        RenderJobSpec {
            job_id,
            engine: RenderEngine::Polyamour,
            digest_algo: DigestAlgorithm::Both,
            scene_hash: sha256(b"polyamour-scene-v1"),
            width: 1920,
            height: 1080,
            total_chunks,
            frame_start: 0,
            frame_count: 60,
            chunk_timeout_ms: 2_000,
            max_retries: 3,
        }
    }

    #[test]
    fn sha256_matches_fips_180_4_vectors() {
        // SHA-256("") = e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855
        let empty = sha256(b"");
        assert_eq!(
            empty,
            [
                0xe3, 0xb0, 0xc4, 0x42, 0x98, 0xfc, 0x1c, 0x14, 0x9a, 0xfb, 0xf4, 0xc8, 0x99, 0x6f,
                0xb9, 0x24, 0x27, 0xae, 0x41, 0xe4, 0x64, 0x9b, 0x93, 0x4c, 0xa4, 0x95, 0x99, 0x1b,
                0x78, 0x52, 0xb8, 0x55
            ]
        );

        // SHA-256("abc") = ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad
        let abc = sha256(b"abc");
        assert_eq!(
            abc,
            [
                0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea, 0x41, 0x41, 0x40, 0xde, 0x5d, 0xae,
                0x22, 0x23, 0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c, 0xb4, 0x10, 0xff, 0x61,
                0xf2, 0x00, 0x15, 0xad
            ]
        );
    }

    #[test]
    fn render_job_spec_sxp9_wire_roundtrip() {
        let spec = sample_job(77, 16);
        let wire = spec.encode_sxp_frame(12, 5).expect("encode sxp job");
        let (hdr, decoded, consumed) = RenderJobSpec::decode_sxp_frame(&wire).expect("decode sxp");
        assert_eq!(consumed, wire.len());
        assert_eq!(hdr.seq, 12);
        assert_eq!(hdr.stream_id, 5);
        assert_eq!(decoded, spec);
    }

    #[test]
    fn render_offload_dispatch_work_stealing_and_worker_failover() {
        let mut sched = OffloadScheduler::new();
        sched.register_worker(1, "node-a", 2, 1_000).unwrap();
        sched.register_worker(2, "node-b", 2, 1_000).unwrap();
        sched.submit_job(sample_job(42, 4)).unwrap();

        // Dispatch 2 chunks to worker 1, 2 chunks to worker 2.
        let a0 = sched.dispatch_next(1, 1_000).unwrap();
        let a1 = sched.dispatch_next(1, 1_000).unwrap();
        let a2 = sched.dispatch_next(2, 1_000).unwrap();
        let a3 = sched.dispatch_next(2, 1_000).unwrap();
        assert_eq!((a0.chunk_index, a1.chunk_index, a2.chunk_index, a3.chunk_index), (0, 1, 2, 3));

        // Worker 2 finishes both of its chunks cleanly with valid SHA-256 + FNV-1a digests.
        for cidx in [2u32, 3u32] {
            let payload = vec![cidx as u8; 512];
            let digest = ChunkDigest::compute(&payload);
            sched.complete_chunk(2, 42, cidx, &payload, digest, 1_200).unwrap();
        }

        // Worker 2 is now idle while worker 1 still holds 2 chunks -> work-stealing!
        let stolen = sched.dispatch_next(2, 1_250).expect("worker 2 steals chunk");
        assert_eq!(stolen.stolen_from, Some(1));
        assert_eq!(stolen.attempt, 2);
        let stolen_idx = stolen.chunk_index;
        let other_idx = if stolen_idx == 0 { 1 } else { 0 };

        // Corrupted digest on stolen chunk is rejected and re-queued.
        let bad_payload = vec![0xAAu8; 256];
        let mut bad_digest = ChunkDigest::compute(&bad_payload);
        bad_digest.sha256[0] ^= 0xFF;
        assert_eq!(
            sched.complete_chunk(2, 42, stolen_idx, &bad_payload, bad_digest, 1_300),
            Err(OffloadError::DigestMismatch)
        );

        // Worker 1 stops sending heartbeats -> reap_stale_workers marks it dead and
        // reassigns its remaining chunk.
        sched.heartbeat(2, 4_500).unwrap();
        let reclaimed = sched.reap_stale_workers(4_500, 2_500);
        assert_eq!(reclaimed.len(), 1);
        assert_eq!(reclaimed[0].chunk_index, other_idx);
        assert_eq!(reclaimed[0].previous_worker_id, 1);
        assert!(!reclaimed[0].permanently_failed);
        assert!(!sched.worker_info(1).unwrap().alive);

        // Worker 2 picks up both remaining chunks and finishes the job.
        for _ in 0..2 {
            let assign = sched.dispatch_next(2, 4_600).expect("reassign to worker 2");
            let payload = vec![0x55u8; 512];
            let digest = ChunkDigest::compute(&payload);
            sched
                .complete_chunk(2, 42, assign.chunk_index, &payload, digest, 4_700)
                .unwrap();
        }

        let prog = sched.job_progress(42).unwrap();
        assert!(prog.is_complete);
        assert_eq!(prog.completed_chunks, 4);
        assert_eq!(prog.failed_chunks, 0);
        assert_eq!(prog.percent_x100, 10_000);
        assert_eq!(prog.total_output_bytes, 4 * 512);
    }
}
