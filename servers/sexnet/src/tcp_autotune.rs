// SPDX-License-Identifier: GPL-3.0-only
//! Adaptive TCP receive-window autotuning and per-flow telemetry for `sexnet`.
//!
//! Zero-heap, `#![no_std]`, integer-only (no floating-point instructions):
//! - [`TcpAutotune`]: Scales the TCP receive window smoothly between
//!   [`MIN_RCV_WIN`] (`64 KiB`) and [`MAX_RCV_WIN`] (`1 MiB`) using RFC 6298
//!   EWMA RTT tracking and Bandwidth-Delay Product (`2 * BDP`) estimation,
//!   with gentle shrink under memory pressure or prolonged idle epochs.
//! - [`FlowTelemetry`]: Tracks per-flow RTT (µs), TX/RX byte totals,
//!   instantaneous RX/TX throughput (Mbps and centi-Mbps), and autotuned
//!   receive window for Monitor / Tatami observability.
//! - [`NetTelemetrySummary`]: Bounded aggregate telemetry snapshot across
//!   active flows.

/// Minimum (and initial) TCP receive window: 64 KiB.
pub const MIN_RCV_WIN: u32 = 64 * 1024;
/// Maximum TCP receive window: 1 MiB.
pub const MAX_RCV_WIN: u32 = 1024 * 1024;
/// Page granularity for rounded receive-window adjustments (4 KiB).
pub const WIN_STEP_ALIGN: u32 = 4 * 1024;
/// Minimum growth step when scaling up (16 KiB).
pub const MIN_GROW_STEP: u32 = 16 * 1024;
/// Default RTT assumed before the first live RTT sample (20 ms = 20,000 µs).
pub const DEFAULT_RTT_US: u32 = 20_000;
/// Floor for measured RTT samples to avoid divide-by-zero (100 µs).
pub const MIN_RTT_US: u32 = 100;
/// Minimum epoch duration before recalculating BDP / instantaneous throughput (10 ms).
pub const MIN_EPOCH_US: u64 = 10_000;

/// Memory pressure signal fed into [`TcpAutotune`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum MemoryPressure {
    /// Normal operation: window may grow up to `MAX_RCV_WIN` following `2 * BDP`.
    None = 0,
    /// Moderate pressure: gently shrink window by 25% per epoch toward `MIN_RCV_WIN`.
    Moderate = 1,
    /// High pressure: shrink window by 50% per epoch toward `MIN_RCV_WIN`.
    High = 2,
}

#[inline]
const fn align_win_up(bytes: u32) -> u32 {
    if bytes <= MIN_RCV_WIN {
        return MIN_RCV_WIN;
    }
    if bytes >= MAX_RCV_WIN {
        return MAX_RCV_WIN;
    }
    let rem = bytes % WIN_STEP_ALIGN;
    let rounded = if rem == 0 {
        bytes
    } else {
        bytes.saturating_add(WIN_STEP_ALIGN - rem)
    };
    if rounded > MAX_RCV_WIN {
        MAX_RCV_WIN
    } else {
        rounded
    }
}

#[inline]
const fn align_win_down(bytes: u32) -> u32 {
    if bytes <= MIN_RCV_WIN {
        return MIN_RCV_WIN;
    }
    if bytes >= MAX_RCV_WIN {
        return MAX_RCV_WIN;
    }
    let rounded = bytes - (bytes % WIN_STEP_ALIGN);
    if rounded < MIN_RCV_WIN {
        MIN_RCV_WIN
    } else {
        rounded
    }
}

/// Zero-heap adaptive TCP receive-window autotuning state machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TcpAutotune {
    /// Current autotuned receive window in bytes (`[MIN_RCV_WIN, MAX_RCV_WIN]`).
    rcv_win: u32,
    /// Peak receive window reached on this flow.
    peak_rcv_win: u32,
    /// Smoothed RTT (EWMA, α = 1/8) in microseconds.
    srtt_us: u32,
    /// RTT variance (EWMA, α = 1/4) in microseconds.
    rtt_var_us: u32,
    /// Minimum observed RTT in microseconds (0 until first sample).
    min_rtt_us: u32,
    /// Whether at least one RTT sample has been recorded.
    has_rtt_sample: bool,
    /// Timestamp (µs) when the current measurement epoch started.
    epoch_start_us: u64,
    /// Bytes delivered to the application during the current epoch.
    epoch_rx_bytes: u64,
    /// Last computed BDP in bytes.
    last_bdp_bytes: u32,
    /// Number of window scale-up steps performed.
    grow_events: u32,
    /// Number of window shrink steps performed (pressure or idle decay).
    shrink_events: u32,
}

impl TcpAutotune {
    /// Creates a new autotuner starting at [`MIN_RCV_WIN`] (64 KiB).
    pub const fn new() -> Self {
        Self {
            rcv_win: MIN_RCV_WIN,
            peak_rcv_win: MIN_RCV_WIN,
            srtt_us: DEFAULT_RTT_US,
            rtt_var_us: DEFAULT_RTT_US / 2,
            min_rtt_us: 0,
            has_rtt_sample: false,
            epoch_start_us: 0,
            epoch_rx_bytes: 0,
            last_bdp_bytes: 0,
            grow_events: 0,
            shrink_events: 0,
        }
    }

    /// Resets the autotuner for a fresh connection.
    pub fn reset(&mut self) {
        *self = Self::new();
    }

    /// Returns the current autotuned receive window in bytes.
    #[inline]
    pub const fn rcv_win(&self) -> u32 {
        self.rcv_win
    }

    /// Returns the peak receive window reached on this flow.
    #[inline]
    pub const fn peak_rcv_win(&self) -> u32 {
        self.peak_rcv_win
    }

    /// Returns the smoothed RTT (EWMA) in microseconds.
    #[inline]
    pub const fn srtt_us(&self) -> u32 {
        self.srtt_us
    }

    /// Returns the RTT variance in microseconds.
    #[inline]
    pub const fn rtt_var_us(&self) -> u32 {
        self.rtt_var_us
    }

    /// Returns the minimum observed RTT in microseconds (or `0` if unsampled).
    #[inline]
    pub const fn min_rtt_us(&self) -> u32 {
        self.min_rtt_us
    }

    /// Returns the most recently estimated Bandwidth-Delay Product in bytes.
    #[inline]
    pub const fn last_bdp_bytes(&self) -> u32 {
        self.last_bdp_bytes
    }

    /// Returns `(grow_events, shrink_events)`.
    #[inline]
    pub const fn adjustment_counts(&self) -> (u32, u32) {
        (self.grow_events, self.shrink_events)
    }

    /// Feeds a new RTT measurement (in microseconds) into the EWMA estimator.
    pub fn record_rtt_us(&mut self, sample_us: u32) {
        let s = if sample_us < MIN_RTT_US {
            MIN_RTT_US
        } else {
            sample_us
        };
        if !self.has_rtt_sample {
            self.has_rtt_sample = true;
            self.srtt_us = s;
            self.rtt_var_us = (s / 2).max(MIN_RTT_US);
            self.min_rtt_us = s;
        } else {
            let diff = self.srtt_us.abs_diff(s);
            self.rtt_var_us = ((3u64 * self.rtt_var_us as u64 + diff as u64) / 4) as u32;
            self.srtt_us = ((7u64 * self.srtt_us as u64 + s as u64) / 8) as u32;
            if s < self.min_rtt_us {
                self.min_rtt_us = s;
            }
        }
    }

    /// Records `bytes` delivered on the receive path at timestamp `now_us`,
    /// advancing the autotuning state machine when an RTT epoch elapses.
    /// Returns the updated receive window in bytes.
    pub fn on_rx_bytes(&mut self, bytes: usize, now_us: u64, pressure: MemoryPressure) -> u32 {
        if self.epoch_start_us == 0 {
            self.epoch_start_us = now_us;
        }
        self.epoch_rx_bytes = self.epoch_rx_bytes.saturating_add(bytes as u64);
        self.tick(now_us, pressure)
    }

    /// Evaluates whether a measurement epoch has elapsed and updates `rcv_win`
    /// smoothly according to BDP and `pressure`.
    pub fn tick(&mut self, now_us: u64, pressure: MemoryPressure) -> u32 {
        if self.epoch_start_us == 0 {
            self.epoch_start_us = now_us;
            return self.rcv_win;
        }

        let dt_us = now_us.saturating_sub(self.epoch_start_us);
        let min_window_us = (self.srtt_us as u64).max(MIN_EPOCH_US);
        if dt_us < min_window_us {
            return self.rcv_win;
        }

        // Compute BDP = delivered_bytes * srtt_us / dt_us in u128 to prevent overflow.
        let bdp_u128 = (self.epoch_rx_bytes as u128)
            .saturating_mul(self.srtt_us as u128)
            / (dt_us as u128);
        let bdp = if bdp_u128 > u32::MAX as u128 {
            u32::MAX
        } else {
            bdp_u128 as u32
        };
        self.last_bdp_bytes = bdp;

        let old_win = self.rcv_win;
        match pressure {
            MemoryPressure::High => {
                // Gentle-but-firm 50% shrink toward MIN_RCV_WIN.
                let shrunk = align_win_down(self.rcv_win / 2);
                self.rcv_win = shrunk.max(MIN_RCV_WIN);
            }
            MemoryPressure::Moderate => {
                // Gentle 25% shrink toward MIN_RCV_WIN.
                let shrunk = align_win_down(self.rcv_win - self.rcv_win / 4);
                self.rcv_win = shrunk.max(MIN_RCV_WIN);
            }
            MemoryPressure::None => {
                if self.epoch_rx_bytes == 0 {
                    // Idle epoch: gently decay by 1/8 toward MIN_RCV_WIN.
                    let decayed = align_win_down(self.rcv_win - self.rcv_win / 8);
                    self.rcv_win = decayed.max(MIN_RCV_WIN);
                } else {
                    // Target 2 * BDP clamped to [MIN_RCV_WIN, MAX_RCV_WIN].
                    let target_u128 = bdp_u128.saturating_mul(2);
                    let target = if target_u128 >= MAX_RCV_WIN as u128 {
                        MAX_RCV_WIN
                    } else if target_u128 <= MIN_RCV_WIN as u128 {
                        MIN_RCV_WIN
                    } else {
                        align_win_up(target_u128 as u32)
                    };

                    if target > self.rcv_win {
                        // Smooth ramp: step halfway to target (at least MIN_GROW_STEP),
                        // capped at 2x current window per RTT epoch.
                        let delta = target - self.rcv_win;
                        let step = (delta / 2).max(MIN_GROW_STEP).min(delta);
                        let cap = self.rcv_win.saturating_mul(2).min(MAX_RCV_WIN);
                        self.rcv_win = align_win_up(self.rcv_win.saturating_add(step)).min(cap).min(target);
                    } else if target < self.rcv_win {
                        // Gently ease down 1/4 of the excess when BDP drops.
                        let excess = self.rcv_win - target;
                        let step = excess / 4;
                        if step >= WIN_STEP_ALIGN {
                            self.rcv_win = align_win_down(self.rcv_win - step).max(target);
                        }
                    }
                }
            }
        }

        if self.rcv_win > old_win {
            self.grow_events = self.grow_events.saturating_add(1);
            if self.rcv_win > self.peak_rcv_win {
                self.peak_rcv_win = self.rcv_win;
            }
        } else if self.rcv_win < old_win {
            self.shrink_events = self.shrink_events.saturating_add(1);
        }

        self.epoch_start_us = now_us;
        self.epoch_rx_bytes = 0;
        self.rcv_win
    }
}

/// Snapshot of per-flow telemetry exported for Monitor / Tatami.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FlowTelemetrySnapshot {
    /// Smoothed RTT in microseconds.
    pub rtt_us: u32,
    /// Minimum observed RTT in microseconds.
    pub min_rtt_us: u32,
    /// Total transmitted bytes over the lifetime of this flow.
    pub tx_bytes: u64,
    /// Total received bytes over the lifetime of this flow.
    pub rx_bytes: u64,
    /// Instantaneous receive throughput in centi-Mbps (e.g. `1250` = `12.50 Mbps`).
    pub rx_mbps_x100: u32,
    /// Instantaneous transmit throughput in centi-Mbps (e.g. `1250` = `12.50 Mbps`).
    pub tx_mbps_x100: u32,
    /// Current autotuned receive window in bytes.
    pub rcv_win: u32,
    /// Peak autotuned receive window in bytes.
    pub peak_rcv_win: u32,
}

impl FlowTelemetrySnapshot {
    /// Instantaneous RX throughput rounded down to whole Mbps.
    #[inline]
    pub const fn rx_mbps(&self) -> u32 {
        self.rx_mbps_x100 / 100
    }

    /// Instantaneous TX throughput rounded down to whole Mbps.
    #[inline]
    pub const fn tx_mbps(&self) -> u32 {
        self.tx_mbps_x100 / 100
    }
}

/// Aggregate telemetry summary across all active flows in `sexnet` for Monitor / Tatami.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NetTelemetrySummary {
    pub active_flows: u32,
    pub total_tx_bytes: u64,
    pub total_rx_bytes: u64,
    pub total_rx_mbps_x100: u32,
    pub total_tx_mbps_x100: u32,
    pub avg_rtt_us: u32,
    pub max_rcv_win: u32,
}

/// Zero-heap per-flow telemetry tracker (RTT µs, TX/RX bytes, instantaneous Mbps).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FlowTelemetry {
    tx_bytes: u64,
    rx_bytes: u64,
    connect_start_us: u64,
    connect_rtt_measured: bool,
    tx_window_start_us: u64,
    rx_window_start_us: u64,
    window_tx_bytes: u64,
    window_rx_bytes: u64,
    rx_mbps_x100: u32,
    tx_mbps_x100: u32,
}

impl FlowTelemetry {
    /// Creates an empty telemetry tracker.
    pub const fn new() -> Self {
        Self {
            tx_bytes: 0,
            rx_bytes: 0,
            connect_start_us: 0,
            connect_rtt_measured: false,
            tx_window_start_us: 0,
            rx_window_start_us: 0,
            window_tx_bytes: 0,
            window_rx_bytes: 0,
            rx_mbps_x100: 0,
            tx_mbps_x100: 0,
        }
    }

    /// Resets all counters for a reused slot.
    pub fn reset(&mut self) {
        *self = Self::new();
    }

    /// Marks the timestamp (µs) when a TCP `CONNECT` was initiated so the
    /// initial handshake RTT can be sampled once the flow becomes `Open`.
    pub fn mark_connect_start(&mut self, now_us: u64) {
        self.connect_start_us = now_us;
        self.connect_rtt_measured = false;
        self.tx_window_start_us = now_us;
        self.rx_window_start_us = now_us;
    }

    /// If `mark_connect_start` was called and handshake RTT has not yet been
    /// recorded, computes the elapsed RTT (µs) and feeds it into `autotune`.
    pub fn mark_connected(&mut self, now_us: u64, autotune: &mut TcpAutotune) {
        if self.connect_start_us != 0 && !self.connect_rtt_measured {
            self.connect_rtt_measured = true;
            let elapsed = now_us.saturating_sub(self.connect_start_us);
            let rtt_us = if elapsed > u32::MAX as u64 {
                u32::MAX
            } else {
                elapsed as u32
            };
            autotune.record_rtt_us(rtt_us);
        }
    }

    /// Records transmitted bytes at `now_us` and updates instantaneous TX Mbps
    /// whenever the sampling window (`>= MIN_EPOCH_US`) rolls over.
    pub fn record_tx(&mut self, bytes: usize, now_us: u64) {
        if self.tx_window_start_us == 0 {
            self.tx_window_start_us = now_us;
        }
        let b = bytes as u64;
        self.tx_bytes = self.tx_bytes.saturating_add(b);
        self.window_tx_bytes = self.window_tx_bytes.saturating_add(b);
        self.maybe_roll_tx(now_us);
    }

    /// Records received bytes at `now_us`, updating instantaneous RX Mbps and
    /// driving `autotune`.
    pub fn record_rx(
        &mut self,
        bytes: usize,
        now_us: u64,
        autotune: &mut TcpAutotune,
        pressure: MemoryPressure,
    ) -> u32 {
        if self.rx_window_start_us == 0 {
            self.rx_window_start_us = now_us;
        }
        let b = bytes as u64;
        self.rx_bytes = self.rx_bytes.saturating_add(b);
        self.window_rx_bytes = self.window_rx_bytes.saturating_add(b);
        self.maybe_roll_rx(now_us);
        autotune.on_rx_bytes(bytes, now_us, pressure)
    }

    /// Advances the instantaneous throughput windows on periodic ticks even if no
    /// new bytes arrived (so idle flows report 0 Mbps instead of stale peaks).
    pub fn tick(&mut self, now_us: u64, autotune: &mut TcpAutotune, pressure: MemoryPressure) {
        self.maybe_roll_tx(now_us);
        self.maybe_roll_rx(now_us);
        autotune.tick(now_us, pressure);
    }

    fn maybe_roll_tx(&mut self, now_us: u64) {
        if self.tx_window_start_us == 0 {
            self.tx_window_start_us = now_us;
            return;
        }
        let dt_us = now_us.saturating_sub(self.tx_window_start_us);
        if dt_us < MIN_EPOCH_US {
            return;
        }
        let tx_centi = (self.window_tx_bytes as u128).saturating_mul(800) / (dt_us as u128);
        self.tx_mbps_x100 = if tx_centi > u32::MAX as u128 {
            u32::MAX
        } else {
            tx_centi as u32
        };
        self.tx_window_start_us = now_us;
        self.window_tx_bytes = 0;
    }

    fn maybe_roll_rx(&mut self, now_us: u64) {
        if self.rx_window_start_us == 0 {
            self.rx_window_start_us = now_us;
            return;
        }
        let dt_us = now_us.saturating_sub(self.rx_window_start_us);
        if dt_us < MIN_EPOCH_US {
            return;
        }
        // 1 Mbps == 1 bit / µs, so (bytes * 800) / dt_us == Mbps * 100.
        let rx_centi = (self.window_rx_bytes as u128).saturating_mul(800) / (dt_us as u128);
        self.rx_mbps_x100 = if rx_centi > u32::MAX as u128 {
            u32::MAX
        } else {
            rx_centi as u32
        };
        self.rx_window_start_us = now_us;
        self.window_rx_bytes = 0;
    }

    /// Produces a read-only telemetry snapshot for Monitor / Tatami.
    pub const fn snapshot(&self, autotune: &TcpAutotune) -> FlowTelemetrySnapshot {
        FlowTelemetrySnapshot {
            rtt_us: autotune.srtt_us(),
            min_rtt_us: autotune.min_rtt_us(),
            tx_bytes: self.tx_bytes,
            rx_bytes: self.rx_bytes,
            rx_mbps_x100: self.rx_mbps_x100,
            tx_mbps_x100: self.tx_mbps_x100,
            rcv_win: autotune.rcv_win(),
            peak_rcv_win: autotune.peak_rcv_win(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ewma_rtt_tracks_samples_and_min() {
        let mut at = TcpAutotune::new();
        assert_eq!(at.rcv_win(), MIN_RCV_WIN);
        assert_eq!(at.min_rtt_us(), 0);

        at.record_rtt_us(40_000);
        assert_eq!(at.srtt_us(), 40_000);
        assert_eq!(at.min_rtt_us(), 40_000);

        // Lower sample pulls EWMA down smoothly (7/8 * 40000 + 1/8 * 24000 = 38000).
        at.record_rtt_us(24_000);
        assert_eq!(at.srtt_us(), 38_000);
        assert_eq!(at.min_rtt_us(), 24_000);

        // Zero RTT sample is clamped to MIN_RTT_US.
        at.record_rtt_us(0);
        assert_eq!(at.min_rtt_us(), MIN_RTT_US);
    }

    #[test]
    fn smooth_scale_up_from_64k_to_1m_on_high_bdp() {
        let mut at = TcpAutotune::new();
        // 50 ms RTT, 200 Mbps flow => BDP = 1.25 MB => 2*BDP > 1 MiB cap.
        at.record_rtt_us(50_000);

        let mut now_us = 1_000_000u64;
        at.on_rx_bytes(0, now_us, MemoryPressure::None);
        let mut prev = at.rcv_win();
        assert_eq!(prev, MIN_RCV_WIN);

        // Feed 1.25 MB every 50 ms epoch; verify monotonic smooth ramp up to MAX_RCV_WIN.
        let mut saw_intermediate = false;
        for _ in 0..10 {
            now_us += 50_000;
            let win = at.on_rx_bytes(1_250_000, now_us, MemoryPressure::None);
            assert!(win >= prev, "window should not shrink under high BDP");
            assert!(win <= MAX_RCV_WIN, "window must never exceed 1 MiB");
            if win > MIN_RCV_WIN && win < MAX_RCV_WIN {
                saw_intermediate = true;
            }
            prev = win;
        }
        assert!(saw_intermediate, "window should scale smoothly rather than jumping in 1 step");
        assert_eq!(at.rcv_win(), MAX_RCV_WIN);
        assert_eq!(at.peak_rcv_win(), MAX_RCV_WIN);
        assert!(at.adjustment_counts().0 > 0);
    }

    #[test]
    fn gentle_shrink_under_memory_pressure_and_idle() {
        let mut at = TcpAutotune::new();
        at.record_rtt_us(20_000);

        let mut now_us = 100_000u64;
        at.on_rx_bytes(0, now_us, MemoryPressure::None);
        // Ramp up to 1 MiB first (600 KB per 20 ms -> 2*BDP = 1.2 MB > 1 MiB cap).
        for _ in 0..10 {
            now_us += 20_000;
            at.on_rx_bytes(600_000, now_us, MemoryPressure::None);
        }
        assert_eq!(at.rcv_win(), MAX_RCV_WIN);

        // Moderate pressure shrinks gently by 25% (1 MiB -> 768 KiB).
        now_us += 20_000;
        let w1 = at.tick(now_us, MemoryPressure::Moderate);
        assert_eq!(w1, 768 * 1024);

        // High pressure shrinks by 50% (768 KiB -> 384 KiB).
        now_us += 20_000;
        let w2 = at.tick(now_us, MemoryPressure::High);
        assert_eq!(w2, 384 * 1024);

        // Repeated high pressure never drops below MIN_RCV_WIN (64 KiB).
        for _ in 0..10 {
            now_us += 20_000;
            let w = at.tick(now_us, MemoryPressure::High);
            assert!(w >= MIN_RCV_WIN);
        }
        assert_eq!(at.rcv_win(), MIN_RCV_WIN);
        assert!(at.adjustment_counts().1 > 0);
    }

    #[test]
    fn flow_telemetry_mbps_and_connect_rtt() {
        let mut at = TcpAutotune::new();
        let mut tel = FlowTelemetry::new();

        // Connect takes 12 ms -> 12,000 µs RTT.
        tel.mark_connect_start(1_000_000);
        tel.mark_connected(1_012_000, &mut at);
        assert_eq!(at.srtt_us(), 12_000);

        // Send 25,000 bytes and receive 125,000 bytes over a 10 ms (10,000 µs) window:
        // RX = 125,000 * 8 / 10,000 = 100.00 Mbps (10_000 centi-Mbps).
        // TX = 25,000 * 8 / 10,000 = 20.00 Mbps (2_000 centi-Mbps).
        tel.record_tx(25_000, 1_010_000);
        tel.record_rx(125_000, 1_010_000, &mut at, MemoryPressure::None);
        let snap = tel.snapshot(&at);
        assert_eq!(snap.rtt_us, 12_000);
        assert_eq!(snap.min_rtt_us, 12_000);
        assert_eq!(snap.tx_bytes, 25_000);
        assert_eq!(snap.rx_bytes, 125_000);
        assert_eq!(snap.rx_mbps_x100, 10_000);
        assert_eq!(snap.rx_mbps(), 100);
        assert_eq!(snap.tx_mbps_x100, 2_000);
        assert_eq!(snap.tx_mbps(), 20);

        // Idle epoch decays instantaneous Mbps back to 0 while preserving byte totals.
        tel.tick(1_030_000, &mut at, MemoryPressure::None);
        let idle = tel.snapshot(&at);
        assert_eq!(idle.rx_mbps_x100, 0);
        assert_eq!(idle.tx_mbps_x100, 0);
        assert_eq!(idle.rx_bytes, 125_000);
        assert_eq!(idle.tx_bytes, 25_000);
    }
}
