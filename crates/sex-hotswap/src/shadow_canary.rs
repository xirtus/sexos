// SPDX-License-Identifier: GPL-3.0-only
#![forbid(unsafe_code)]
//! Shadow Canary Soak & 100 ms Instant Rollback Engine.
//!
//! Tracks a newly hotswapped SexOS system server across a configurable soak
//! window (`min_soak_ms`, `min_samples`, `max_p99_us`, `max_p99_regression_pct`,
//! `max_faults`, `max_rss_growth_pct`) and emits a deterministic [`CanaryVerdict`]:
//!
//! - [`CanaryVerdict::Soaking`]: Canary is healthy so far but has not yet met
//!   the full soak duration and minimum sample count.
//! - [`CanaryVerdict::Promote`]: Canary passed all latency, fault, memory,
//!   invariant, and shadow-traffic diff checks across the full soak window and
//!   is safe to promote to live traffic.
//! - [`CanaryVerdict::RollbackLatencyRegression`]: Observed `p99` latency
//!   exceeded either `max_p99_us` or `max_p99_regression_pct` over baseline.
//! - [`CanaryVerdict::RollbackFaultSpike`]: Cumulative faults exceeded
//!   `max_faults` (default `0`, immediate rollback on any fault).
//! - [`CanaryVerdict::RollbackMemorySpike`]: Resident set size (RSS) growth
//!   exceeded `max_rss_growth_pct` over the previous generation's baseline.
//! - [`CanaryVerdict::RollbackInvariantViolation`]: A runtime/capsule invariant
//!   failed or mirrored shadow traffic produced a response-hash mismatch.
//!
//! Any `Rollback*` verdict latches immediately so the hotswap coordinator can
//! execute a `< 4 ms` instant rollback to the previous generation without ever
//! rebooting.
//!
//! Pure `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, zero external crate
//! dependencies, and pure integer arithmetic (`+soft-float` safe).

#[cfg(test)]
extern crate alloc;

use alloc::vec::Vec;
use core::fmt;

/// Maximum number of latency samples retained in the bounded ring buffer.
pub const MAX_SAMPLES: usize = 256;

/// Maximum number of divergent shadow-traffic records retained in a diff report.
pub const MAX_RECORDED_MISMATCHES: usize = 64;

/// Default minimum soak duration in milliseconds (`100 ms`).
pub const DEFAULT_MIN_SOAK_MS: u64 = 100;

/// Default minimum sample count required before promotion.
pub const DEFAULT_MIN_SAMPLES: u32 = 32;

/// Default absolute `p99` latency ceiling in microseconds (`4 ms`).
pub const DEFAULT_MAX_P99_US: u64 = 4_000;

/// Default maximum permitted `p99` latency regression over baseline (`15%`).
pub const DEFAULT_MAX_P99_REGRESSION_PCT: u32 = 15;

/// Default maximum permitted fault count during soak (`0` = instant rollback on any fault).
pub const DEFAULT_MAX_FAULTS: u32 = 0;

/// Default maximum permitted RSS memory growth over baseline (`20%`).
pub const DEFAULT_MAX_RSS_GROWTH_PCT: u32 = 20;

/// Default maximum permitted shadow traffic response-hash mismatches (`0`).
pub const DEFAULT_MAX_SHADOW_MISMATCHES: u64 = 0;

/// Target upper bound for instant rollback to the previous server generation (`< 4 ms`).
pub const INSTANT_ROLLBACK_BUDGET_US: u64 = 4_000;

/// Validation error returned when a [`CanaryPolicy`] contains invalid bounds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CanaryPolicyError {
    /// `min_samples` must be at least `1`.
    ZeroMinSamples,
    /// `max_p99_us` must be greater than `0`.
    ZeroMaxP99Us,
}

impl fmt::Display for CanaryPolicyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ZeroMinSamples => f.write_str("canary policy min_samples must be >= 1"),
            Self::ZeroMaxP99Us => f.write_str("canary policy max_p99_us must be > 0"),
        }
    }
}

/// Configurable soak thresholds governing canary promotion vs instant rollback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CanaryPolicy {
    /// Minimum elapsed soak duration in milliseconds before promotion.
    pub min_soak_ms: u64,
    /// Minimum number of samples required before promotion.
    pub min_samples: u32,
    /// Hard absolute `p99` latency ceiling in microseconds.
    pub max_p99_us: u64,
    /// Maximum allowed relative `p99` regression over baseline, in whole percent.
    pub max_p99_regression_pct: u32,
    /// Maximum tolerated cumulative faults during soak (`0` = any fault rolls back).
    pub max_faults: u32,
    /// Maximum allowed RSS growth over baseline, in whole percent.
    pub max_rss_growth_pct: u32,
    /// Maximum tolerated shadow-traffic response-hash mismatches (`0` = zero divergence).
    pub max_shadow_mismatches: u64,
}

impl Default for CanaryPolicy {
    fn default() -> Self {
        Self {
            min_soak_ms: DEFAULT_MIN_SOAK_MS,
            min_samples: DEFAULT_MIN_SAMPLES,
            max_p99_us: DEFAULT_MAX_P99_US,
            max_p99_regression_pct: DEFAULT_MAX_P99_REGRESSION_PCT,
            max_faults: DEFAULT_MAX_FAULTS,
            max_rss_growth_pct: DEFAULT_MAX_RSS_GROWTH_PCT,
            max_shadow_mismatches: DEFAULT_MAX_SHADOW_MISMATCHES,
        }
    }
}

impl CanaryPolicy {
    /// Validate policy invariants before starting a soak run.
    pub const fn validate(&self) -> Result<(), CanaryPolicyError> {
        if self.min_samples == 0 {
            return Err(CanaryPolicyError::ZeroMinSamples);
        }
        if self.max_p99_us == 0 {
            return Err(CanaryPolicyError::ZeroMaxP99Us);
        }
        Ok(())
    }
}

/// Reference metrics from the previous live generation used to detect regressions
/// and anchor instant rollback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CanaryBaseline {
    /// Generation identifier of the previous stable server (rollback target).
    pub prev_generation: u64,
    /// Generation identifier of the newly hotswapped canary server.
    pub canary_generation: u64,
    /// Baseline `p99` latency of the previous generation in microseconds (`0` disables relative check).
    pub baseline_p99_us: u64,
    /// Baseline RSS memory usage of the previous generation in bytes (`0` disables relative check).
    pub baseline_rss_bytes: u64,
    /// Monotonic timestamp (ms) when the canary soak window started.
    pub soak_start_ms: u64,
}

/// Single telemetry observation recorded from the canary server during soak.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CanarySample {
    /// Monotonic observation timestamp in milliseconds.
    pub timestamp_ms: u64,
    /// Observed request or IPC handling latency in microseconds.
    pub latency_us: u64,
    /// Faults/errors observed in this sample (`0` for healthy).
    pub faults: u32,
    /// Current resident set size (RSS) of the canary server in bytes.
    pub rss_bytes: u64,
    /// Whether all runtime and `SXSX` capsule invariants held during this sample.
    pub invariants_ok: bool,
}

/// Deterministic decision emitted by [`ShadowCanaryRunner`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CanaryVerdict {
    /// Canary is healthy so far; continue soaking until window and sample floor are met.
    Soaking,
    /// Canary satisfied all soak criteria; safe to promote to live traffic.
    Promote,
    /// Canary `p99` latency exceeded the absolute cap or relative regression budget.
    RollbackLatencyRegression,
    /// Canary cumulative faults exceeded `max_faults`.
    RollbackFaultSpike,
    /// Canary RSS grew beyond `max_rss_growth_pct` over baseline.
    RollbackMemorySpike,
    /// Canary violated a runtime invariant or diverged on mirrored shadow traffic.
    RollbackInvariantViolation,
}

impl CanaryVerdict {
    /// Returns `true` if this verdict demands an immediate rollback.
    pub const fn is_rollback(self) -> bool {
        matches!(
            self,
            Self::RollbackLatencyRegression
                | Self::RollbackFaultSpike
                | Self::RollbackMemorySpike
                | Self::RollbackInvariantViolation
        )
    }

    /// Returns `true` if the soak has reached a terminal decision (`Promote` or `Rollback*`).
    pub const fn is_terminal(self) -> bool {
        !matches!(self, Self::Soaking)
    }
}

/// Exact integer latency percentiles computed over a [`LatencyRingBuffer`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LatencyPercentiles {
    /// Number of samples included in this calculation (`0..=MAX_SAMPLES`).
    pub sample_count: usize,
    /// Minimum observed latency in microseconds.
    pub min_us: u64,
    /// Exact integer 50th percentile (median) latency in microseconds.
    pub p50_us: u64,
    /// Exact integer 95th percentile latency in microseconds.
    pub p95_us: u64,
    /// Exact integer 99th percentile latency in microseconds.
    pub p99_us: u64,
    /// Maximum observed latency in microseconds.
    pub max_us: u64,
}

/// Bounded fixed-capacity ring buffer (`MAX_SAMPLES = 256`) for zero-allocation
/// latency tracking and exact integer percentile computation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LatencyRingBuffer {
    samples: [u64; MAX_SAMPLES],
    write_idx: usize,
    len: usize,
}

impl Default for LatencyRingBuffer {
    fn default() -> Self {
        Self::new()
    }
}

impl LatencyRingBuffer {
    /// Create an empty latency ring buffer.
    pub const fn new() -> Self {
        Self {
            samples: [0; MAX_SAMPLES],
            write_idx: 0,
            len: 0,
        }
    }

    /// Push a latency observation in microseconds, overwriting the oldest entry
    /// once `MAX_SAMPLES` is reached.
    pub fn push(&mut self, latency_us: u64) {
        self.samples[self.write_idx] = latency_us;
        self.write_idx = (self.write_idx + 1) % MAX_SAMPLES;
        if self.len < MAX_SAMPLES {
            self.len += 1;
        }
    }

    /// Number of samples currently stored in the ring buffer (`0..=MAX_SAMPLES`).
    pub const fn len(&self) -> usize {
        self.len
    }

    /// Returns `true` if no samples have been recorded yet.
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Compute exact integer `min`, `p50`, `p95`, `p99`, and `max` latencies
    /// using the nearest-rank ceiling method (`rank = ceil(n * p / 100)`).
    pub fn percentiles(&self) -> LatencyPercentiles {
        if self.len == 0 {
            return LatencyPercentiles::default();
        }

        let mut sorted = [0u64; MAX_SAMPLES];
        let count = self.len;
        if count < MAX_SAMPLES {
            sorted[..count].copy_from_slice(&self.samples[..count]);
        } else {
            sorted.copy_from_slice(&self.samples);
        }

        let slice = &mut sorted[..count];
        slice.sort_unstable();

        LatencyPercentiles {
            sample_count: count,
            min_us: slice[0],
            p50_us: slice[nearest_rank_index(count, 50)],
            p95_us: slice[nearest_rank_index(count, 95)],
            p99_us: slice[nearest_rank_index(count, 99)],
            max_us: slice[count - 1],
        }
    }
}

/// Exact integer nearest-rank index for percentile `pct` (`1..=100`) over `len` (`>= 1`)
/// sorted items: `index = ceil(len * pct / 100) - 1`.
#[inline]
const fn nearest_rank_index(len: usize, pct: usize) -> usize {
    let rank = (len * pct + 99) / 100;
    if rank == 0 {
        0
    } else if rank >= len {
        len - 1
    } else {
        rank - 1
    }
}

/// Instant rollback handoff directive emitted when a canary fails soak.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RollbackDirective {
    /// Previous healthy server generation to restore immediately.
    pub restore_generation: u64,
    /// Faulty canary generation being aborted.
    pub aborted_generation: u64,
    /// Specific rollback verdict that triggered the abort.
    pub verdict: CanaryVerdict,
    /// Strict rollback execution budget in microseconds (`< 4 ms`).
    pub rollback_budget_us: u64,
    /// Elapsed soak duration in milliseconds when rollback was triggered.
    pub elapsed_soak_ms: u64,
    /// Latency percentiles observed up to the instant of rollback.
    pub percentiles: LatencyPercentiles,
}

/// Record of a single divergent mirrored request between primary and canary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShadowMismatch {
    /// Request identifier for correlation.
    pub request_id: u64,
    /// 256-bit response digest from the live primary server.
    pub primary_hash: [u8; 32],
    /// 256-bit response digest from the shadow canary server.
    pub canary_hash: [u8; 32],
    /// Primary response latency in microseconds.
    pub primary_latency_us: u64,
    /// Canary response latency in microseconds.
    pub canary_latency_us: u64,
}

/// Side-by-side comparison report between live primary and shadow canary traffic.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShadowDiffReport {
    /// Total mirrored request pairs compared.
    pub total_compared: u64,
    /// Number of pairs whose response hashes matched identically.
    pub hash_matches: u64,
    /// Number of pairs whose response hashes diverged.
    pub hash_mismatches: u64,
    /// Mismatch rate in integer basis points (`0..=10_000`, where `100` = `1.00%`).
    pub mismatch_rate_bps: u32,
    /// Exact integer latency percentiles for primary responses.
    pub primary_percentiles: LatencyPercentiles,
    /// Exact integer latency percentiles for shadow canary responses.
    pub canary_percentiles: LatencyPercentiles,
    /// Signed `p99` latency delta (`canary_p99 - primary_p99`) in microseconds.
    pub p99_delta_us: i64,
    /// Whole-percent `p99` regression of canary over primary (`0` if canary <= primary).
    pub p99_regression_pct: u32,
    /// Bounded list of observed response-hash mismatches (up to `MAX_RECORDED_MISMATCHES`).
    pub mismatches: Vec<ShadowMismatch>,
}

impl ShadowDiffReport {
    /// Returns `true` when at least one request was mirrored and zero hashes diverged.
    pub const fn is_clean(&self) -> bool {
        self.total_compared > 0 && self.hash_mismatches == 0
    }
}

/// Side-by-side shadow traffic comparator tracking response hashes and latencies.
#[derive(Clone, Debug)]
pub struct ShadowTrafficDiffer {
    total_compared: u64,
    hash_matches: u64,
    hash_mismatches: u64,
    primary_latencies: LatencyRingBuffer,
    canary_latencies: LatencyRingBuffer,
    mismatches: Vec<ShadowMismatch>,
}

impl Default for ShadowTrafficDiffer {
    fn default() -> Self {
        Self::new()
    }
}

impl ShadowTrafficDiffer {
    /// Create a fresh shadow traffic differ.
    pub const fn new() -> Self {
        Self {
            total_compared: 0,
            hash_matches: 0,
            hash_mismatches: 0,
            primary_latencies: LatencyRingBuffer::new(),
            canary_latencies: LatencyRingBuffer::new(),
            mismatches: Vec::new(),
        }
    }

    /// Record a mirrored primary/canary response pair using precomputed 256-bit hashes.
    ///
    /// Returns `true` if the response hashes match, `false` if they diverged.
    pub fn record_pair(
        &mut self,
        request_id: u64,
        primary_hash: [u8; 32],
        canary_hash: [u8; 32],
        primary_latency_us: u64,
        canary_latency_us: u64,
    ) -> bool {
        self.total_compared = self.total_compared.saturating_add(1);
        self.primary_latencies.push(primary_latency_us);
        self.canary_latencies.push(canary_latency_us);

        if constant_time_eq_32(&primary_hash, &canary_hash) {
            self.hash_matches = self.hash_matches.saturating_add(1);
            true
        } else {
            self.hash_mismatches = self.hash_mismatches.saturating_add(1);
            if self.mismatches.len() < MAX_RECORDED_MISMATCHES {
                self.mismatches.push(ShadowMismatch {
                    request_id,
                    primary_hash,
                    canary_hash,
                    primary_latency_us,
                    canary_latency_us,
                });
            }
            false
        }
    }

    /// Record a mirrored primary/canary response pair from raw payload bytes,
    /// hashing both payloads with pure-Rust FIPS 180-4 SHA-256.
    ///
    /// Returns `true` if the response digests match, `false` if they diverged.
    pub fn record_payload_pair(
        &mut self,
        request_id: u64,
        primary_payload: &[u8],
        canary_payload: &[u8],
        primary_latency_us: u64,
        canary_latency_us: u64,
    ) -> bool {
        let primary_hash = sha256(primary_payload);
        let canary_hash = sha256(canary_payload);
        self.record_pair(
            request_id,
            primary_hash,
            canary_hash,
            primary_latency_us,
            canary_latency_us,
        )
    }

    /// Total number of response-hash mismatches observed so far.
    pub const fn mismatch_count(&self) -> u64 {
        self.hash_mismatches
    }

    /// Generate a snapshot [`ShadowDiffReport`] comparing primary and canary.
    pub fn report(&self) -> ShadowDiffReport {
        let primary_percentiles = self.primary_latencies.percentiles();
        let canary_percentiles = self.canary_latencies.percentiles();

        let mismatch_rate_bps = if self.total_compared == 0 {
            0
        } else {
            let scaled = u128::from(self.hash_mismatches) * 10_000 / u128::from(self.total_compared);
            if scaled > 10_000 {
                10_000
            } else {
                scaled as u32
            }
        };

        let p99_delta_us = if canary_percentiles.p99_us >= primary_percentiles.p99_us {
            let diff = canary_percentiles.p99_us - primary_percentiles.p99_us;
            if diff > i64::MAX as u64 {
                i64::MAX
            } else {
                diff as i64
            }
        } else {
            let diff = primary_percentiles.p99_us - canary_percentiles.p99_us;
            if diff > i64::MAX as u64 {
                i64::MIN
            } else {
                -(diff as i64)
            }
        };

        let p99_regression_pct = if primary_percentiles.p99_us > 0
            && canary_percentiles.p99_us > primary_percentiles.p99_us
        {
            let diff = u128::from(canary_percentiles.p99_us - primary_percentiles.p99_us);
            let pct = (diff * 100) / u128::from(primary_percentiles.p99_us);
            if pct > u128::from(u32::MAX) {
                u32::MAX
            } else {
                pct as u32
            }
        } else {
            0
        };

        ShadowDiffReport {
            total_compared: self.total_compared,
            hash_matches: self.hash_matches,
            hash_mismatches: self.hash_mismatches,
            mismatch_rate_bps,
            primary_percentiles,
            canary_percentiles,
            p99_delta_us,
            p99_regression_pct,
            mismatches: self.mismatches.clone(),
        }
    }
}

/// Shadow Canary Soak & 100 ms Instant Rollback Engine.
///
/// Ingests telemetry samples and mirrored shadow-traffic pairs for a newly
/// hotswapped server generation, computing exact integer latency percentiles
/// over a bounded ring buffer (`MAX_SAMPLES = 256`) and latching a deterministic
/// [`CanaryVerdict`] (`Soaking`, `Promote`, or `Rollback*`).
#[derive(Clone, Debug)]
pub struct ShadowCanaryRunner {
    policy: CanaryPolicy,
    baseline: CanaryBaseline,
    latencies: LatencyRingBuffer,
    shadow_differ: ShadowTrafficDiffer,
    total_samples: u32,
    total_faults: u32,
    peak_rss_bytes: u64,
    last_timestamp_ms: u64,
    verdict: CanaryVerdict,
}

impl ShadowCanaryRunner {
    /// Create a new [`ShadowCanaryRunner`] after validating the [`CanaryPolicy`].
    pub fn new(policy: CanaryPolicy, baseline: CanaryBaseline) -> Result<Self, CanaryPolicyError> {
        policy.validate()?;
        Ok(Self {
            policy,
            baseline,
            latencies: LatencyRingBuffer::new(),
            shadow_differ: ShadowTrafficDiffer::new(),
            total_samples: 0,
            total_faults: 0,
            peak_rss_bytes: baseline.baseline_rss_bytes,
            last_timestamp_ms: baseline.soak_start_ms,
            verdict: CanaryVerdict::Soaking,
        })
    }

    /// Return the active [`CanaryPolicy`].
    pub const fn policy(&self) -> CanaryPolicy {
        self.policy
    }

    /// Return the baseline metrics of the previous generation.
    pub const fn baseline(&self) -> CanaryBaseline {
        self.baseline
    }

    /// Return the current latched [`CanaryVerdict`].
    pub const fn verdict(&self) -> CanaryVerdict {
        self.verdict
    }

    /// Total number of canary telemetry samples ingested.
    pub const fn total_samples(&self) -> u32 {
        self.total_samples
    }

    /// Cumulative fault count observed during soak.
    pub const fn total_faults(&self) -> u32 {
        self.total_faults
    }

    /// Peak resident set size (RSS) observed during soak, in bytes.
    pub const fn peak_rss_bytes(&self) -> u64 {
        self.peak_rss_bytes
    }

    /// Elapsed soak duration in milliseconds based on monotonic sample timestamps.
    pub const fn elapsed_soak_ms(&self) -> u64 {
        self.last_timestamp_ms
            .saturating_sub(self.baseline.soak_start_ms)
    }

    /// Current exact integer `p50`/`p95`/`p99` latencies over the ring buffer.
    pub fn percentiles(&self) -> LatencyPercentiles {
        self.latencies.percentiles()
    }

    /// Snapshot of the side-by-side shadow traffic diff report.
    pub fn shadow_diff_report(&self) -> ShadowDiffReport {
        self.shadow_differ.report()
    }

    /// If the runner has latched a `Rollback*` verdict, emit an instant
    /// [`RollbackDirective`] targeting the previous generation within `< 4 ms`.
    pub fn rollback_directive(&self) -> Option<RollbackDirective> {
        if !self.verdict.is_rollback() {
            return None;
        }
        Some(RollbackDirective {
            restore_generation: self.baseline.prev_generation,
            aborted_generation: self.baseline.canary_generation,
            verdict: self.verdict,
            rollback_budget_us: INSTANT_ROLLBACK_BUDGET_US,
            elapsed_soak_ms: self.elapsed_soak_ms(),
            percentiles: self.latencies.percentiles(),
        })
    }

    /// Record a telemetry [`CanarySample`] and immediately evaluate soak health.
    ///
    /// Terminal verdicts (`Promote` or any `Rollback*`) are latched; subsequent
    /// samples return the latched verdict without altering the decision.
    pub fn record_sample(&mut self, sample: CanarySample) -> CanaryVerdict {
        if self.verdict.is_terminal() {
            return self.verdict;
        }

        if sample.timestamp_ms > self.last_timestamp_ms {
            self.last_timestamp_ms = sample.timestamp_ms;
        }

        self.total_samples = self.total_samples.saturating_add(1);
        self.latencies.push(sample.latency_us);
        self.total_faults = self.total_faults.saturating_add(sample.faults);
        if sample.rss_bytes > self.peak_rss_bytes {
            self.peak_rss_bytes = sample.rss_bytes;
        }

        // 1. Immediate invariant violation check.
        if !sample.invariants_ok {
            self.verdict = CanaryVerdict::RollbackInvariantViolation;
            return self.verdict;
        }

        // 2. Immediate fault spike check.
        if self.total_faults > self.policy.max_faults {
            self.verdict = CanaryVerdict::RollbackFaultSpike;
            return self.verdict;
        }

        // 3. Immediate RSS memory spike check (exact integer cross-multiplication).
        if exceeds_growth_pct(
            sample.rss_bytes,
            self.baseline.baseline_rss_bytes,
            self.policy.max_rss_growth_pct,
        ) {
            self.verdict = CanaryVerdict::RollbackMemorySpike;
            return self.verdict;
        }

        // 4. Immediate p99 latency regression check (absolute cap + relative over baseline).
        let pct = self.latencies.percentiles();
        if pct.p99_us > self.policy.max_p99_us
            || exceeds_growth_pct(
                pct.p99_us,
                self.baseline.baseline_p99_us,
                self.policy.max_p99_regression_pct,
            )
        {
            self.verdict = CanaryVerdict::RollbackLatencyRegression;
            return self.verdict;
        }

        // 5. Promote once both soak duration and minimum sample floor are satisfied.
        if self.elapsed_soak_ms() >= self.policy.min_soak_ms
            && self.total_samples >= self.policy.min_samples
        {
            self.verdict = CanaryVerdict::Promote;
        }

        self.verdict
    }

    /// Record a side-by-side mirrored shadow request pair using precomputed 256-bit
    /// response hashes. If cumulative hash mismatches exceed `policy.max_shadow_mismatches`,
    /// immediately latches [`CanaryVerdict::RollbackInvariantViolation`].
    pub fn record_shadow_pair(
        &mut self,
        request_id: u64,
        primary_hash: [u8; 32],
        canary_hash: [u8; 32],
        primary_latency_us: u64,
        canary_latency_us: u64,
    ) -> CanaryVerdict {
        self.shadow_differ.record_pair(
            request_id,
            primary_hash,
            canary_hash,
            primary_latency_us,
            canary_latency_us,
        );

        if !self.verdict.is_terminal()
            && self.shadow_differ.mismatch_count() > self.policy.max_shadow_mismatches
        {
            self.verdict = CanaryVerdict::RollbackInvariantViolation;
        }

        self.verdict
    }

    /// Record a side-by-side mirrored shadow request pair from raw response payloads.
    pub fn record_shadow_payloads(
        &mut self,
        request_id: u64,
        primary_payload: &[u8],
        canary_payload: &[u8],
        primary_latency_us: u64,
        canary_latency_us: u64,
    ) -> CanaryVerdict {
        let primary_hash = sha256(primary_payload);
        let canary_hash = sha256(canary_payload);
        self.record_shadow_pair(
            request_id,
            primary_hash,
            canary_hash,
            primary_latency_us,
            canary_latency_us,
        )
    }
}

/// Exact integer growth check: returns `true` iff `observed` strictly exceeds
/// `baseline * (100 + max_growth_pct) / 100`. Disabled when `baseline == 0`.
#[inline]
const fn exceeds_growth_pct(observed: u64, baseline: u64, max_growth_pct: u32) -> bool {
    if baseline == 0 {
        return false;
    }
    let lhs = (observed as u128) * 100;
    let rhs = (baseline as u128) * (100 + (max_growth_pct as u128));
    lhs > rhs
}

/// Constant-time 32-byte digest comparison (zero branches on secret/hash bytes).
#[inline]
fn constant_time_eq_32(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let mut diff = 0u8;
    let mut i = 0usize;
    while i < 32 {
        diff |= a[i] ^ b[i];
        i += 1;
    }
    diff == 0
}

/// Pure-Rust `#![no_std]` FIPS 180-4 SHA-256 for deterministic shadow-traffic response hashing.
pub fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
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

    let mut state: [u32; 8] = [
        0x6a09_e667,
        0xbb67_ae85,
        0x3c6e_f372,
        0xa54f_f53a,
        0x510e_527f,
        0x9b05_688c,
        0x1f83_d9ab,
        0x5be0_cd19,
    ];

    let compress = |st: &mut [u32; 8], block: &[u8; 64]| {
        let mut w = [0u32; 64];
        let mut i = 0usize;
        while i < 16 {
            let j = i * 4;
            w[i] = u32::from_be_bytes([block[j], block[j + 1], block[j + 2], block[j + 3]]);
            i += 1;
        }
        while i < 64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
            i += 1;
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *st;
        let mut r = 0usize;
        while r < 64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[r])
                .wrapping_add(w[r]);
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
            r += 1;
        }

        st[0] = st[0].wrapping_add(a);
        st[1] = st[1].wrapping_add(b);
        st[2] = st[2].wrapping_add(c);
        st[3] = st[3].wrapping_add(d);
        st[4] = st[4].wrapping_add(e);
        st[5] = st[5].wrapping_add(f);
        st[6] = st[6].wrapping_add(g);
        st[7] = st[7].wrapping_add(h);
    };

    let full_blocks = data.len() / 64;
    let mut b_idx = 0usize;
    while b_idx < full_blocks {
        let mut block = [0u8; 64];
        let start = b_idx * 64;
        block.copy_from_slice(&data[start..start + 64]);
        compress(&mut state, &block);
        b_idx += 1;
    }

    let rem = &data[full_blocks * 64..];
    let mut pad = [0u8; 64];
    pad[..rem.len()].copy_from_slice(rem);
    pad[rem.len()] = 0x80;

    let bit_len = (data.len() as u64).wrapping_mul(8);
    if rem.len() >= 56 {
        compress(&mut state, &pad);
        pad = [0u8; 64];
    }
    pad[56..64].copy_from_slice(&bit_len.to_be_bytes());
    compress(&mut state, &pad);

    let mut out = [0u8; 32];
    let mut i = 0usize;
    while i < 8 {
        out[i * 4..i * 4 + 4].copy_from_slice(&state[i].to_be_bytes());
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn default_baseline() -> CanaryBaseline {
        CanaryBaseline {
            prev_generation: 7,
            canary_generation: 8,
            baseline_p99_us: 1_000,
            baseline_rss_bytes: 16 * 1024 * 1024, // 16 MiB
            soak_start_ms: 1_000,
        }
    }

    fn healthy_sample(ts_ms: u64, latency_us: u64) -> CanarySample {
        CanarySample {
            timestamp_ms: ts_ms,
            latency_us,
            faults: 0,
            rss_bytes: 16 * 1024 * 1024 + 512 * 1024, // +3.1% RSS
            invariants_ok: true,
        }
    }

    #[test]
    fn clean_soak_promotes_after_window_and_min_samples() {
        let policy = CanaryPolicy {
            min_soak_ms: 100,
            min_samples: 10,
            max_p99_us: 4_000,
            max_p99_regression_pct: 15,
            max_faults: 0,
            max_rss_growth_pct: 20,
            max_shadow_mismatches: 0,
        };
        let mut runner = ShadowCanaryRunner::new(policy, default_baseline()).unwrap();

        // Feed 9 samples spanning 90 ms -> still Soaking.
        for i in 0..9u64 {
            let v = runner.record_sample(healthy_sample(1_000 + i * 10, 800 + i * 20));
            assert_eq!(v, CanaryVerdict::Soaking);
        }

        // 10th sample at 1_095 ms (elapsed 95 ms < 100 ms) -> still Soaking.
        let v = runner.record_sample(healthy_sample(1_095, 950));
        assert_eq!(v, CanaryVerdict::Soaking);

        // 11th sample at 1_100 ms (elapsed 100 ms >= 100 ms, samples 11 >= 10) -> Promote!
        let v = runner.record_sample(healthy_sample(1_100, 990));
        assert_eq!(v, CanaryVerdict::Promote);
        assert!(v.is_terminal());
        assert!(!v.is_rollback());
        assert!(runner.rollback_directive().is_none());
    }

    #[test]
    fn instant_fault_spike_triggers_immediate_rollback() {
        let mut runner =
            ShadowCanaryRunner::new(CanaryPolicy::default(), default_baseline()).unwrap();

        assert_eq!(
            runner.record_sample(healthy_sample(1_005, 500)),
            CanaryVerdict::Soaking
        );

        // Single fault with default max_faults = 0 immediately triggers RollbackFaultSpike.
        let fault_sample = CanarySample {
            timestamp_ms: 1_010,
            latency_us: 510,
            faults: 1,
            rss_bytes: 16 * 1024 * 1024,
            invariants_ok: true,
        };
        let v = runner.record_sample(fault_sample);
        assert_eq!(v, CanaryVerdict::RollbackFaultSpike);
        assert!(v.is_rollback());
        assert_eq!(runner.total_faults(), 1);

        let dir = runner.rollback_directive().expect("rollback directive");
        assert_eq!(dir.restore_generation, 7);
        assert_eq!(dir.aborted_generation, 8);
        assert_eq!(dir.verdict, CanaryVerdict::RollbackFaultSpike);
        assert_eq!(dir.rollback_budget_us, INSTANT_ROLLBACK_BUDGET_US);
    }

    #[test]
    fn p99_relative_latency_regression_triggers_rollback() {
        // baseline_p99_us = 1_000, max_p99_regression_pct = 15 -> max allowed = 1_150 us.
        let mut runner =
            ShadowCanaryRunner::new(CanaryPolicy::default(), default_baseline()).unwrap();

        // 1_150 us is exactly +15% -> still allowed.
        assert_eq!(
            runner.record_sample(healthy_sample(1_005, 1_150)),
            CanaryVerdict::Soaking
        );

        // 1_151 us is strictly > +15% -> immediate RollbackLatencyRegression.
        let v = runner.record_sample(healthy_sample(1_010, 1_151));
        assert_eq!(v, CanaryVerdict::RollbackLatencyRegression);
        assert!(v.is_rollback());
    }

    #[test]
    fn p99_absolute_latency_cap_triggers_rollback() {
        let mut baseline = default_baseline();
        baseline.baseline_p99_us = 0; // disable relative check to isolate absolute cap
        let policy = CanaryPolicy {
            max_p99_us: 2_000,
            ..CanaryPolicy::default()
        };
        let mut runner = ShadowCanaryRunner::new(policy, baseline).unwrap();

        assert_eq!(
            runner.record_sample(healthy_sample(1_005, 2_000)),
            CanaryVerdict::Soaking
        );
        assert_eq!(
            runner.record_sample(healthy_sample(1_010, 2_001)),
            CanaryVerdict::RollbackLatencyRegression
        );
    }

    #[test]
    fn memory_rss_spike_triggers_rollback() {
        // baseline_rss_bytes = 16 MiB, max_rss_growth_pct = 20 -> max allowed = 19.2 MiB
        let baseline = default_baseline();
        let max_allowed_rss = (baseline.baseline_rss_bytes * 120) / 100;
        let mut runner = ShadowCanaryRunner::new(CanaryPolicy::default(), baseline).unwrap();

        let edge_ok = CanarySample {
            timestamp_ms: 1_005,
            latency_us: 600,
            faults: 0,
            rss_bytes: max_allowed_rss,
            invariants_ok: true,
        };
        assert_eq!(runner.record_sample(edge_ok), CanaryVerdict::Soaking);

        let spike = CanarySample {
            timestamp_ms: 1_010,
            latency_us: 600,
            faults: 0,
            rss_bytes: max_allowed_rss + 1,
            invariants_ok: true,
        };
        assert_eq!(
            runner.record_sample(spike),
            CanaryVerdict::RollbackMemorySpike
        );
        assert_eq!(runner.peak_rss_bytes(), max_allowed_rss + 1);
    }

    #[test]
    fn invariant_violation_triggers_immediate_rollback() {
        let mut runner =
            ShadowCanaryRunner::new(CanaryPolicy::default(), default_baseline()).unwrap();

        let bad = CanarySample {
            timestamp_ms: 1_001,
            latency_us: 200,
            faults: 0,
            rss_bytes: 16 * 1024 * 1024,
            invariants_ok: false,
        };
        assert_eq!(
            runner.record_sample(bad),
            CanaryVerdict::RollbackInvariantViolation
        );
    }

    #[test]
    fn exact_integer_p50_p95_p99_percentiles() {
        let mut ring = LatencyRingBuffer::new();
        assert!(ring.is_empty());
        assert_eq!(ring.percentiles(), LatencyPercentiles::default());

        // Insert 1..=100 in reverse order to verify sorting.
        for v in (1..=100u64).rev() {
            ring.push(v * 10);
        }
        assert_eq!(ring.len(), 100);

        let pct = ring.percentiles();
        assert_eq!(pct.sample_count, 100);
        assert_eq!(pct.min_us, 10);
        assert_eq!(pct.p50_us, 500);
        assert_eq!(pct.p95_us, 950);
        assert_eq!(pct.p99_us, 990);
        assert_eq!(pct.max_us, 1_000);
    }

    #[test]
    fn ring_buffer_bounds_at_256_and_evicts_oldest() {
        let mut ring = LatencyRingBuffer::new();

        // First 256 samples are high (5_000 us).
        for _ in 0..MAX_SAMPLES {
            ring.push(5_000);
        }
        assert_eq!(ring.len(), MAX_SAMPLES);
        assert_eq!(ring.percentiles().p99_us, 5_000);

        // Overwrite all 256 entries with 1..=256 us.
        for v in 1..=(MAX_SAMPLES as u64) {
            ring.push(v);
        }
        assert_eq!(ring.len(), MAX_SAMPLES);
        let pct = ring.percentiles();
        assert_eq!(pct.min_us, 1);
        assert_eq!(pct.p50_us, 128);
        assert_eq!(pct.p95_us, 244);
        assert_eq!(pct.p99_us, 254);
        assert_eq!(pct.max_us, 256);
    }

    #[test]
    fn shadow_traffic_diff_detects_response_hash_mismatch() {
        let mut runner =
            ShadowCanaryRunner::new(CanaryPolicy::default(), default_baseline()).unwrap();

        // 3 identical primary/canary responses.
        for req_id in 1..=3u64 {
            let v = runner.record_shadow_payloads(req_id, b"status=ok;gen=1", b"status=ok;gen=1", 400, 420);
            assert_eq!(v, CanaryVerdict::Soaking);
        }
        assert!(runner.shadow_diff_report().is_clean());

        // 4th mirrored request diverges -> immediate RollbackInvariantViolation.
        let v = runner.record_shadow_payloads(4, b"status=ok;val=42", b"status=ok;val=99", 400, 500);
        assert_eq!(v, CanaryVerdict::RollbackInvariantViolation);

        let report = runner.shadow_diff_report();
        assert!(!report.is_clean());
        assert_eq!(report.total_compared, 4);
        assert_eq!(report.hash_matches, 3);
        assert_eq!(report.hash_mismatches, 1);
        assert_eq!(report.mismatch_rate_bps, 2_500); // 25.00%
        assert_eq!(report.mismatches.len(), 1);
        assert_eq!(report.mismatches[0].request_id, 4);
        assert_ne!(
            report.mismatches[0].primary_hash,
            report.mismatches[0].canary_hash
        );
        assert_eq!(report.p99_delta_us, 100);
        assert_eq!(report.p99_regression_pct, 25);
    }

    #[test]
    fn rollback_verdict_is_latched_against_subsequent_healthy_samples() {
        let policy = CanaryPolicy {
            min_soak_ms: 50,
            min_samples: 3,
            ..CanaryPolicy::default()
        };
        let mut runner = ShadowCanaryRunner::new(policy, default_baseline()).unwrap();

        // Trigger fault rollback immediately.
        let bad = CanarySample {
            timestamp_ms: 1_005,
            latency_us: 300,
            faults: 1,
            rss_bytes: 16 * 1024 * 1024,
            invariants_ok: true,
        };
        assert_eq!(runner.record_sample(bad), CanaryVerdict::RollbackFaultSpike);

        // Subsequent healthy samples well past min_soak_ms must NOT promote.
        for i in 1..=10u64 {
            let v = runner.record_sample(healthy_sample(1_000 + i * 20, 300));
            assert_eq!(v, CanaryVerdict::RollbackFaultSpike);
        }
        assert_eq!(runner.verdict(), CanaryVerdict::RollbackFaultSpike);
    }

    #[test]
    fn policy_validation_rejects_zero_bounds() {
        let bad_samples = CanaryPolicy {
            min_samples: 0,
            ..CanaryPolicy::default()
        };
        assert_eq!(
            ShadowCanaryRunner::new(bad_samples, default_baseline()).unwrap_err(),
            CanaryPolicyError::ZeroMinSamples
        );

        let bad_p99 = CanaryPolicy {
            max_p99_us: 0,
            ..CanaryPolicy::default()
        };
        assert_eq!(
            ShadowCanaryRunner::new(bad_p99, default_baseline()).unwrap_err(),
            CanaryPolicyError::ZeroMaxP99Us
        );
    }

    #[test]
    fn sha256_matches_fips_180_4_test_vector() {
        // SHA-256("abc") = ba7816bf 8f01cfea 414140de 5dae2223 b00361a3 96177a9c b410ff61 f20015ad
        let digest = sha256(b"abc");
        let expected: [u8; 32] = [
            0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea, 0x41, 0x41, 0x40, 0xde, 0x5d, 0xae,
            0x22, 0x23, 0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c, 0xb4, 0x10, 0xff, 0x61,
            0xf2, 0x00, 0x15, 0xad,
        ];
        assert_eq!(digest, expected);
    }
}
