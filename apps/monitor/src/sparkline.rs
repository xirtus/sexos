// SPDX-License-Identifier: GPL-3.0-only
//! Zero-heap, `#![no_std]` sparkline telemetry engine for Mesh (`apps/monitor`).
//!
//! Provides:
//! - [`SparkRing<N>`]: fixed-capacity circular buffer (default 64 samples) with
//!   rolling `min`, `max`, `avg`, `p95`, latest delta, and [`Trend`].
//! - Unicode block-bar rendering (`▁▂▃▄▅▆▇█`) into caller-owned stack buffers.
//! - Normalized pixel-height bar coordinates ([`BarCoord`]) for GUI plotting.
//! - [`TelemetryDeck`]: pre-allocated multi-channel telemetry store covering
//!   total & per-core CPU %, RAM pressure %, NVMe IOPS, Net RX/TX Mbps,
//!   compositor frame p99 µs, and battery watts (in tenths of a watt).

#![allow(dead_code)]

/// Default rolling sample window for each telemetry channel.
pub const DEFAULT_SAMPLES: usize = 64;

/// Maximum per-core CPU sparkline channels tracked by [`TelemetryDeck`].
pub const MAX_CORES: usize = 16;

/// Eight-level Unicode lower-block characters used for sparkline rendering.
pub const BLOCKS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];

/// Direction of change between the two most recent samples.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trend {
    Rising,
    Falling,
    Flat,
}

impl Trend {
    /// Unicode arrow glyph representing the trend.
    pub const fn arrow(self) -> char {
        match self {
            Trend::Rising => '▲',
            Trend::Falling => '▼',
            Trend::Flat => '─',
        }
    }

    /// Printable ASCII indicator for fixed-font UI canvases.
    pub const fn ascii(self) -> u8 {
        match self {
            Trend::Rising => b'+',
            Trend::Falling => b'-',
            Trend::Flat => b'=',
        }
    }
}

/// Summary statistics computed over a [`SparkRing`]'s current window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SparkStats {
    pub count: usize,
    pub min: u32,
    pub max: u32,
    pub avg: u32,
    pub p95: u32,
    pub latest: u32,
    pub delta: i64,
    pub trend: Trend,
}

/// Normalized pixel-height bar coordinate for GUI sparkline plotting.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct BarCoord {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub value: u32,
    /// Quantized height level in `0..=7`.
    pub level: u8,
}

/// Zero-heap fixed-capacity circular buffer of `u32` telemetry samples.
#[derive(Clone, Copy, Debug)]
pub struct SparkRing<const N: usize = DEFAULT_SAMPLES> {
    buf: [u32; N],
    head: usize,
    len: usize,
}

impl<const N: usize> SparkRing<N> {
    /// Create an empty ring buffer (const-constructible for `static` storage).
    pub const fn new() -> Self {
        Self {
            buf: [0; N],
            head: 0,
            len: 0,
        }
    }

    /// Maximum number of samples held before overwriting the oldest.
    pub const fn capacity(&self) -> usize {
        N
    }

    /// Number of samples currently stored (`0..=N`).
    pub const fn len(&self) -> usize {
        self.len
    }

    /// Returns `true` if no samples have been pushed yet.
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Reset the ring buffer to empty without touching heap memory.
    pub fn clear(&mut self) {
        self.head = 0;
        self.len = 0;
    }

    /// Push a new sample, evicting the oldest if full.
    pub fn push(&mut self, value: u32) {
        if N == 0 {
            return;
        }
        self.buf[self.head] = value;
        self.head = (self.head + 1) % N;
        if self.len < N {
            self.len += 1;
        }
    }

    /// Retrieve sample at chronological index `idx` (`0` = oldest, `len - 1` = newest).
    pub fn get(&self, idx: usize) -> Option<u32> {
        if idx >= self.len || N == 0 {
            return None;
        }
        let start = if self.len == N { self.head } else { 0 };
        Some(self.buf[(start + idx) % N])
    }

    /// Most recently pushed sample.
    pub fn latest(&self) -> Option<u32> {
        if self.len == 0 {
            None
        } else {
            self.get(self.len - 1)
        }
    }

    /// Second most recently pushed sample.
    pub fn previous(&self) -> Option<u32> {
        if self.len < 2 {
            None
        } else {
            self.get(self.len - 2)
        }
    }

    /// Rolling minimum across stored samples (`0` when empty).
    pub fn min(&self) -> u32 {
        if self.len == 0 {
            return 0;
        }
        let mut m = u32::MAX;
        for i in 0..self.len {
            if let Some(v) = self.get(i) {
                if v < m {
                    m = v;
                }
            }
        }
        m
    }

    /// Rolling maximum across stored samples (`0` when empty).
    pub fn max(&self) -> u32 {
        let mut m = 0u32;
        for i in 0..self.len {
            if let Some(v) = self.get(i) {
                if v > m {
                    m = v;
                }
            }
        }
        m
    }

    /// Integer arithmetic mean across stored samples (`0` when empty).
    pub fn avg(&self) -> u32 {
        if self.len == 0 {
            return 0;
        }
        let mut sum = 0u64;
        for i in 0..self.len {
            if let Some(v) = self.get(i) {
                sum += v as u64;
            }
        }
        (sum / self.len as u64) as u32
    }

    /// Nearest-rank 95th percentile computed on the stack with zero heap allocation.
    pub fn p95(&self) -> u32 {
        if self.len == 0 {
            return 0;
        }
        let mut scratch = [0u32; N];
        for i in 0..self.len {
            scratch[i] = self.get(i).unwrap_or(0);
        }
        // Insertion sort is zero-heap, branch-friendly, and fast for N <= 128.
        for i in 1..self.len {
            let key = scratch[i];
            let mut j = i;
            while j > 0 && scratch[j - 1] > key {
                scratch[j] = scratch[j - 1];
                j -= 1;
            }
            scratch[j] = key;
        }
        let rank = (self.len * 95 + 99) / 100; // ceil(0.95 * len)
        let idx = rank.saturating_sub(1).min(self.len - 1);
        scratch[idx]
    }

    /// Signed difference between the latest sample and the previous sample.
    pub fn delta(&self) -> i64 {
        match (self.latest(), self.previous()) {
            (Some(cur), Some(prev)) => cur as i64 - prev as i64,
            _ => 0,
        }
    }

    /// Trend direction derived from [`Self::delta`].
    pub fn trend(&self) -> Trend {
        let d = self.delta();
        if d > 0 {
            Trend::Rising
        } else if d < 0 {
            Trend::Falling
        } else {
            Trend::Flat
        }
    }

    /// Compute all rolling statistics in one call.
    pub fn stats(&self) -> SparkStats {
        SparkStats {
            count: self.len,
            min: self.min(),
            max: self.max(),
            avg: self.avg(),
            p95: self.p95(),
            latest: self.latest().unwrap_or(0),
            delta: self.delta(),
            trend: self.trend(),
        }
    }

    /// Quantize a sample value into an 8-level bucket (`0..=7`) against `top`.
    pub fn quantize(value: u32, top: u32) -> u8 {
        if top == 0 || value == 0 {
            return 0;
        }
        let clamped = value.min(top) as u64;
        // Map (0..=top) -> 0..=7 with rounding to nearest level.
        let level = (clamped * 7 + (top as u64 / 2)) / top as u64;
        level.min(7) as u8
    }

    /// Render the chronological sparkline as Unicode block characters (`▁`..`█`)
    /// into a caller-supplied UTF-8 byte buffer. Returns the number of bytes written.
    ///
    /// Each block glyph is 3 bytes in UTF-8; if `out` is smaller than `len * 3`,
    /// the most recent samples that fit in `out` are rendered.
    pub fn render_unicode(&self, ceiling: Option<u32>, out: &mut [u8]) -> usize {
        if self.len == 0 || out.len() < 3 {
            return 0;
        }
        let max_chars = out.len() / 3;
        let skip = self.len.saturating_sub(max_chars);
        let top = ceiling.unwrap_or_else(|| self.max()).max(1);
        let mut written = 0usize;
        for i in skip..self.len {
            let v = self.get(i).unwrap_or(0);
            let lvl = Self::quantize(v, top) as usize;
            let ch = BLOCKS[lvl];
            let encoded = ch.encode_utf8(&mut out[written..written + 3]);
            written += encoded.len();
        }
        written
    }

    /// Compute normalized pixel-height bar coordinates for GUI rendering inside
    /// rectangle `(x, y, w, h)`. Bars are bottom-aligned and ordered chronologically
    /// from left to right. Returns the number of bars written into `out`.
    pub fn plot_bars(
        &self,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        ceiling: Option<u32>,
        out: &mut [BarCoord],
    ) -> usize {
        if self.len == 0 || w <= 0 || h <= 0 || out.is_empty() {
            return 0;
        }
        let count = self.len.min(out.len());
        let skip = self.len - count;
        let top = ceiling.unwrap_or_else(|| self.max()).max(1);
        let gap: i32 = if w >= (count as i32) * 4 { 1 } else { 0 };
        let total_gaps = gap * (count as i32 - 1).max(0);
        let usable_w = (w - total_gaps).max(1);
        let mut wrote = 0usize;

        for i in 0..count {
            let v = self.get(skip + i).unwrap_or(0);
            let x0 = x + ((i as i32) * usable_w) / (count as i32) + (i as i32) * gap;
            let x1 = x + (((i as i32) + 1) * usable_w) / (count as i32) + (i as i32) * gap;
            let bar_w = (x1 - x0).max(1);
            let clamped = v.min(top) as u64;
            let mut bar_h = ((clamped * h as u64) / top as u64) as i32;
            if v > 0 && bar_h == 0 {
                bar_h = 1;
            }
            bar_h = bar_h.clamp(0, h);
            let bar_y = y + h - bar_h;
            out[wrote] = BarCoord {
                x: x0,
                y: bar_y,
                w: bar_w,
                h: bar_h,
                value: v,
                level: Self::quantize(v, top),
            };
            wrote += 1;
        }
        wrote
    }
}

/// Telemetry channels tracked by Mesh's sparkline deck.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MetricKind {
    /// Whole-machine CPU busy permille (`0..=1000`, i.e. `0.0%..=100.0%`).
    CpuTotal,
    /// Per-core CPU busy permille (`0..=1000`) for core index `0..MAX_CORES`.
    CpuCore(usize),
    /// RAM pressure permille (`0..=1000`, i.e. `0.0%..=100.0%`).
    RamPressure,
    /// NVMe / block storage IOPS.
    NvmeIops,
    /// Network receive throughput in Mbps.
    NetRxMbps,
    /// Network transmit throughput in Mbps.
    NetTxMbps,
    /// Compositor frame p99 latency in microseconds.
    CompositorP99Us,
    /// Battery power draw in tenths of a watt (e.g. `145` = `14.5 W`).
    BatteryWattsTenths,
}

impl MetricKind {
    /// Fixed ceiling for percentage/permille channels, or `None` for auto-scaling.
    pub const fn default_ceiling(self) -> Option<u32> {
        match self {
            MetricKind::CpuTotal | MetricKind::CpuCore(_) | MetricKind::RamPressure => Some(1000),
            MetricKind::NvmeIops
            | MetricKind::NetRxMbps
            | MetricKind::NetTxMbps
            | MetricKind::CompositorP99Us
            | MetricKind::BatteryWattsTenths => None,
        }
    }

    /// Short human-readable label.
    pub const fn label(self) -> &'static str {
        match self {
            MetricKind::CpuTotal => "CPU",
            MetricKind::CpuCore(_) => "Core",
            MetricKind::RamPressure => "RAM",
            MetricKind::NvmeIops => "NVMe IOPS",
            MetricKind::NetRxMbps => "Net RX Mbps",
            MetricKind::NetTxMbps => "Net TX Mbps",
            MetricKind::CompositorP99Us => "Frame p99 us",
            MetricKind::BatteryWattsTenths => "Battery W",
        }
    }
}

/// Pre-allocated, zero-heap multi-channel sparkline deck for Mesh.
pub struct TelemetryDeck<const N: usize = DEFAULT_SAMPLES> {
    pub cpu_total: SparkRing<N>,
    pub cpu_cores: [SparkRing<N>; MAX_CORES],
    pub ram_pressure: SparkRing<N>,
    pub nvme_iops: SparkRing<N>,
    pub net_rx_mbps: SparkRing<N>,
    pub net_tx_mbps: SparkRing<N>,
    pub compositor_p99_us: SparkRing<N>,
    pub battery_watts_tenths: SparkRing<N>,
}

impl<const N: usize> TelemetryDeck<N> {
    /// Const-constructible empty deck for `static mut` storage in `no_std` apps.
    pub const fn new() -> Self {
        Self {
            cpu_total: SparkRing::new(),
            cpu_cores: [const { SparkRing::new() }; MAX_CORES],
            ram_pressure: SparkRing::new(),
            nvme_iops: SparkRing::new(),
            net_rx_mbps: SparkRing::new(),
            net_tx_mbps: SparkRing::new(),
            compositor_p99_us: SparkRing::new(),
            battery_watts_tenths: SparkRing::new(),
        }
    }

    /// Push a sample into the specified metric channel.
    pub fn push(&mut self, metric: MetricKind, value: u32) {
        if let Some(ring) = self.ring_mut(metric) {
            ring.push(value);
        }
    }

    /// Borrow the ring for a metric channel.
    pub fn ring(&self, metric: MetricKind) -> Option<&SparkRing<N>> {
        match metric {
            MetricKind::CpuTotal => Some(&self.cpu_total),
            MetricKind::CpuCore(c) => self.cpu_cores.get(c),
            MetricKind::RamPressure => Some(&self.ram_pressure),
            MetricKind::NvmeIops => Some(&self.nvme_iops),
            MetricKind::NetRxMbps => Some(&self.net_rx_mbps),
            MetricKind::NetTxMbps => Some(&self.net_tx_mbps),
            MetricKind::CompositorP99Us => Some(&self.compositor_p99_us),
            MetricKind::BatteryWattsTenths => Some(&self.battery_watts_tenths),
        }
    }

    /// Mutably borrow the ring for a metric channel.
    pub fn ring_mut(&mut self, metric: MetricKind) -> Option<&mut SparkRing<N>> {
        match metric {
            MetricKind::CpuTotal => Some(&mut self.cpu_total),
            MetricKind::CpuCore(c) => self.cpu_cores.get_mut(c),
            MetricKind::RamPressure => Some(&mut self.ram_pressure),
            MetricKind::NvmeIops => Some(&mut self.nvme_iops),
            MetricKind::NetRxMbps => Some(&mut self.net_rx_mbps),
            MetricKind::NetTxMbps => Some(&mut self.net_tx_mbps),
            MetricKind::CompositorP99Us => Some(&mut self.compositor_p99_us),
            MetricKind::BatteryWattsTenths => Some(&mut self.battery_watts_tenths),
        }
    }

    /// Compute rolling statistics for a metric channel.
    pub fn stats(&self, metric: MetricKind) -> Option<SparkStats> {
        self.ring(metric).map(|r| r.stats())
    }

    /// Render a metric channel as a UTF-8 Unicode sparkline into `out`.
    pub fn render_unicode(&self, metric: MetricKind, out: &mut [u8]) -> usize {
        match self.ring(metric) {
            Some(r) => r.render_unicode(metric.default_ceiling(), out),
            None => 0,
        }
    }

    /// Compute GUI bar coordinates for a metric channel.
    pub fn plot_bars(
        &self,
        metric: MetricKind,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        out: &mut [BarCoord],
    ) -> usize {
        match self.ring(metric) {
            Some(r) => r.plot_bars(x, y, w, h, metric.default_ceiling(), out),
            None => 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_ring_stats_are_zero_and_flat() {
        let r: SparkRing<64> = SparkRing::new();
        assert!(r.is_empty());
        assert_eq!(r.len(), 0);
        assert_eq!(r.capacity(), 64);
        assert_eq!(r.latest(), None);
        assert_eq!(r.previous(), None);
        let st = r.stats();
        assert_eq!(st.count, 0);
        assert_eq!(st.min, 0);
        assert_eq!(st.max, 0);
        assert_eq!(st.avg, 0);
        assert_eq!(st.p95, 0);
        assert_eq!(st.delta, 0);
        assert_eq!(st.trend, Trend::Flat);
    }

    #[test]
    fn ring_wraparound_and_chronological_order() {
        let mut r: SparkRing<4> = SparkRing::new();
        for v in [10, 20, 30, 40, 50, 60] {
            r.push(v);
        }
        assert_eq!(r.len(), 4);
        assert_eq!(r.get(0), Some(30));
        assert_eq!(r.get(1), Some(40));
        assert_eq!(r.get(2), Some(50));
        assert_eq!(r.get(3), Some(60));
        assert_eq!(r.get(4), None);
        assert_eq!(r.latest(), Some(60));
        assert_eq!(r.previous(), Some(50));
        assert_eq!(r.delta(), 10);
        assert_eq!(r.trend(), Trend::Rising);
        assert_eq!(r.min(), 30);
        assert_eq!(r.max(), 60);
        assert_eq!(r.avg(), 45);
    }

    #[test]
    fn p95_nearest_rank_and_trend_directions() {
        let mut r: SparkRing<64> = SparkRing::new();
        // Push 20 values: 1..=20. ceil(0.95 * 20) = 19 -> 19th value = 19.
        for v in 1..=20 {
            r.push(v);
        }
        assert_eq!(r.p95(), 19);
        assert_eq!(r.trend(), Trend::Rising);
        assert_eq!(r.trend().arrow(), '▲');
        assert_eq!(r.trend().ascii(), b'+');

        r.push(10);
        assert_eq!(r.delta(), -10);
        assert_eq!(r.trend(), Trend::Falling);
        assert_eq!(r.trend().arrow(), '▼');
        assert_eq!(r.trend().ascii(), b'-');

        r.push(10);
        assert_eq!(r.delta(), 0);
        assert_eq!(r.trend(), Trend::Flat);
        assert_eq!(r.trend().arrow(), '─');
        assert_eq!(r.trend().ascii(), b'=');
    }

    #[test]
    fn unicode_block_rendering_levels() {
        let mut r: SparkRing<8> = SparkRing::new();
        for v in [0, 143, 286, 429, 571, 714, 857, 1000] {
            r.push(v);
        }
        let mut buf = [0u8; 64];
        let n = r.render_unicode(Some(1000), &mut buf);
        let s = core::str::from_utf8(&buf[..n]).unwrap();
        assert_eq!(s, "▁▂▃▄▅▆▇█");

        // Truncated buffer keeps the most recent samples.
        let mut small = [0u8; 9]; // fits 3 block chars
        let n2 = r.render_unicode(Some(1000), &mut small);
        let s2 = core::str::from_utf8(&small[..n2]).unwrap();
        assert_eq!(s2, "▆▇█");
    }

    #[test]
    fn plot_bars_coordinates_are_normalized_and_bottom_aligned() {
        let mut r: SparkRing<4> = SparkRing::new();
        r.push(0);
        r.push(250);
        r.push(500);
        r.push(1000);

        let mut bars = [BarCoord::default(); 8];
        let count = r.plot_bars(10, 20, 40, 100, Some(1000), &mut bars);
        assert_eq!(count, 4);
        assert_eq!(bars[0].h, 0);
        assert_eq!(bars[0].y, 120);
        assert_eq!(bars[1].h, 25);
        assert_eq!(bars[1].y, 95);
        assert_eq!(bars[2].h, 50);
        assert_eq!(bars[2].y, 70);
        assert_eq!(bars[3].h, 100);
        assert_eq!(bars[3].y, 20);
        // X coordinates are strictly increasing and stay inside [10, 50].
        for i in 0..count {
            assert!(bars[i].x >= 10);
            assert!(bars[i].x + bars[i].w <= 50);
            assert!(bars[i].w >= 1);
            if i > 0 {
                assert!(bars[i].x > bars[i - 1].x);
            }
        }
    }

    #[test]
    fn telemetry_deck_covers_all_required_metrics() {
        let mut deck: TelemetryDeck<64> = TelemetryDeck::new();
        deck.push(MetricKind::CpuTotal, 420);
        deck.push(MetricKind::CpuCore(0), 750);
        deck.push(MetricKind::CpuCore(1), 120);
        deck.push(MetricKind::RamPressure, 610);
        deck.push(MetricKind::NvmeIops, 18_500);
        deck.push(MetricKind::NetRxMbps, 420);
        deck.push(MetricKind::NetTxMbps, 95);
        deck.push(MetricKind::CompositorP99Us, 6_400);
        deck.push(MetricKind::BatteryWattsTenths, 145);

        assert_eq!(deck.stats(MetricKind::CpuTotal).unwrap().latest, 420);
        assert_eq!(deck.stats(MetricKind::CpuCore(0)).unwrap().latest, 750);
        assert_eq!(deck.stats(MetricKind::CpuCore(1)).unwrap().latest, 120);
        assert_eq!(deck.stats(MetricKind::RamPressure).unwrap().latest, 610);
        assert_eq!(deck.stats(MetricKind::NvmeIops).unwrap().latest, 18_500);
        assert_eq!(deck.stats(MetricKind::NetRxMbps).unwrap().latest, 420);
        assert_eq!(deck.stats(MetricKind::NetTxMbps).unwrap().latest, 95);
        assert_eq!(deck.stats(MetricKind::CompositorP99Us).unwrap().latest, 6_400);
        assert_eq!(deck.stats(MetricKind::BatteryWattsTenths).unwrap().latest, 145);
        assert!(deck.stats(MetricKind::CpuCore(MAX_CORES)).is_none());

        let mut u = [0u8; 32];
        let len = deck.render_unicode(MetricKind::RamPressure, &mut u);
        assert_eq!(len, 3);
        let mut bars = [BarCoord::default(); 4];
        assert_eq!(deck.plot_bars(MetricKind::NvmeIops, 0, 0, 40, 20, &mut bars), 1);
    }
}
