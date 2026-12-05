// SPDX-License-Identifier: GPL-3.0-only
//! Zero-heap, `#![no_std]` live telemetry aggregator for Mesh (`apps/monitor`).
//!
//! Provides:
//! - [`TelemetryRing<N>`]: fixed-capacity circular buffer of `u64` samples with
//!   rolling `min`, `max`, `avg`, and nearest-rank `p50`/`p95`/`p99` percentiles.
//! - [`MemoryPressure`]: `Nominal` / `Warning` / `Critical` classification.
//! - [`ThermalZone`]: per-zone °C temperature ring with hysteresis alerting
//!   (`high_c` trigger, `clear_c` release).
//! - [`NvmeSmart`]: NVMe SMART wear percentage, controller temperature, media
//!   errors, and critical warning flags with rolling temperature history.
//! - [`ProcessCpuEntry`]: bounded per-process CPU% tracker (tenths of a percent
//!   / permille, 0..=1000 per core) with per-process rolling history.
//! - [`TelemetryHub`]: unified fixed-capacity telemetry store aggregating
//!   per-process CPU%, IPC msgs/sec, kernel capability-cache hit rate (bps),
//!   memory pressure, thermal zones, NVMe SMART, and network RX/TX throughput.

#![allow(dead_code)]

/// Default rolling sample window for telemetry rings.
pub const DEFAULT_RING_CAP: usize = 64;

/// Maximum number of tracked processes in [`TelemetryHub`].
pub const MAX_PROCESSES: usize = 32;

/// Maximum number of thermal zones tracked by [`TelemetryHub`].
pub const MAX_THERMAL_ZONES: usize = 8;

/// Maximum label byte length for process names and thermal zone labels.
pub const LABEL_LEN: usize = 24;

/// Summary statistics computed over a [`TelemetryRing`]'s current window.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct PercentileStats {
    pub count: usize,
    pub min: u64,
    pub max: u64,
    pub avg: u64,
    pub p50: u64,
    pub p95: u64,
    pub p99: u64,
    pub latest: u64,
}

/// Zero-heap fixed-capacity circular buffer of `u64` telemetry samples.
#[derive(Clone, Copy, Debug)]
pub struct TelemetryRing<const N: usize = DEFAULT_RING_CAP> {
    buf: [u64; N],
    head: usize,
    len: usize,
    total_pushed: u64,
}

impl<const N: usize> Default for TelemetryRing<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> TelemetryRing<N> {
    /// Create an empty ring buffer (const-constructible for `static` storage).
    pub const fn new() -> Self {
        Self {
            buf: [0; N],
            head: 0,
            len: 0,
            total_pushed: 0,
        }
    }

    /// Maximum number of samples held before evicting the oldest.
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

    /// Returns `true` if the ring has reached capacity.
    pub const fn is_full(&self) -> bool {
        self.len == N && N > 0
    }

    /// Total number of samples pushed since creation or last [`clear`](Self::clear).
    pub const fn total_pushed(&self) -> u64 {
        self.total_pushed
    }

    /// Reset the ring buffer to empty without touching heap memory.
    pub fn clear(&mut self) {
        self.head = 0;
        self.len = 0;
        self.total_pushed = 0;
    }

    /// Push a new sample, overwriting the oldest when full.
    pub fn push(&mut self, value: u64) {
        if N == 0 {
            return;
        }
        self.buf[self.head] = value;
        self.head = (self.head + 1) % N;
        if self.len < N {
            self.len += 1;
        }
        self.total_pushed = self.total_pushed.saturating_add(1);
    }

    /// Return the `i`-th sample in chronological order (`0` = oldest, `len - 1` = newest).
    pub fn get(&self, i: usize) -> Option<u64> {
        if i >= self.len || N == 0 {
            return None;
        }
        let start = (self.head + N - self.len) % N;
        Some(self.buf[(start + i) % N])
    }

    /// Most recently pushed sample, if any.
    pub fn latest(&self) -> Option<u64> {
        if self.len == 0 {
            None
        } else {
            self.get(self.len - 1)
        }
    }

    /// Oldest sample currently retained in the ring, if any.
    pub fn oldest(&self) -> Option<u64> {
        self.get(0)
    }

    /// Compute nearest-rank percentile (`pct` in `1..=100`) on a stack-sorted copy.
    pub fn percentile(&self, pct: usize) -> u64 {
        if self.len == 0 || N == 0 {
            return 0;
        }
        let mut sorted = [0u64; N];
        let n = self.copy_sorted(&mut sorted);
        nearest_rank(&sorted[..n], pct)
    }

    /// Compute full rolling statistics including `p50`, `p95`, and `p99`.
    pub fn stats(&self) -> PercentileStats {
        if self.len == 0 || N == 0 {
            return PercentileStats::default();
        }
        let mut sorted = [0u64; N];
        let mut sum: u128 = 0;
        for i in 0..self.len {
            let v = self.get(i).unwrap_or(0);
            sorted[i] = v;
            sum += v as u128;
        }
        insertion_sort(&mut sorted[..self.len]);
        let n = self.len;
        PercentileStats {
            count: n,
            min: sorted[0],
            max: sorted[n - 1],
            avg: (sum / n as u128) as u64,
            p50: nearest_rank(&sorted[..n], 50),
            p95: nearest_rank(&sorted[..n], 95),
            p99: nearest_rank(&sorted[..n], 99),
            latest: self.latest().unwrap_or(0),
        }
    }

    fn copy_sorted(&self, out: &mut [u64; N]) -> usize {
        for i in 0..self.len {
            out[i] = self.get(i).unwrap_or(0);
        }
        insertion_sort(&mut out[..self.len]);
        self.len
    }
}

/// In-place insertion sort for small fixed-capacity telemetry windows.
fn insertion_sort(slice: &mut [u64]) {
    let mut i = 1;
    while i < slice.len() {
        let key = slice[i];
        let mut j = i;
        while j > 0 && slice[j - 1] > key {
            slice[j] = slice[j - 1];
            j -= 1;
        }
        slice[j] = key;
        i += 1;
    }
}

/// Nearest-rank percentile over a non-empty ascending sorted slice.
/// `pct` is clamped to `1..=100`.
fn nearest_rank(sorted: &[u64], pct: usize) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let p = pct.clamp(1, 100);
    // ceil(p / 100 * n) - 1, clamped to [0, n - 1].
    let rank = (sorted.len() * p).div_ceil(100);
    let idx = rank.saturating_sub(1).min(sorted.len() - 1);
    sorted[idx]
}

/// Fixed-capacity ASCII/UTF-8 label stored inline without heap allocation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FixedLabel {
    bytes: [u8; LABEL_LEN],
    len: usize,
}

impl Default for FixedLabel {
    fn default() -> Self {
        Self::empty()
    }
}

impl FixedLabel {
    pub const fn empty() -> Self {
        Self {
            bytes: [0; LABEL_LEN],
            len: 0,
        }
    }

    pub fn from_str_trunc(s: &str) -> Self {
        let mut out = Self::empty();
        let src = s.as_bytes();
        let mut n = src.len().min(LABEL_LEN);
        // Avoid splitting a multi-byte UTF-8 character at the boundary.
        while n > 0 && core::str::from_utf8(&src[..n]).is_err() {
            n -= 1;
        }
        out.bytes[..n].copy_from_slice(&src[..n]);
        out.len = n;
        out
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("")
    }
}

/// System memory pressure classification.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum MemoryPressure {
    /// Comfortable headroom (below warning threshold).
    Nominal,
    /// Elevated utilization (at or above warning threshold, below critical).
    Warning,
    /// Severe pressure (at or above critical threshold).
    Critical,
}

impl MemoryPressure {
    /// Classify a memory utilization reading in permille (`0..=1000`, where
    /// `750` = 75.0%) against `warn_permille` and `crit_permille`.
    pub const fn classify(util_permille: u32, warn_permille: u32, crit_permille: u32) -> Self {
        if util_permille >= crit_permille {
            MemoryPressure::Critical
        } else if util_permille >= warn_permille {
            MemoryPressure::Warning
        } else {
            MemoryPressure::Nominal
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            MemoryPressure::Nominal => "nominal",
            MemoryPressure::Warning => "warning",
            MemoryPressure::Critical => "critical",
        }
    }
}

/// Per-process CPU% telemetry slot.
///
/// CPU utilization is tracked in **permille** (`0..=1000` per core, i.e. tenths
/// of a percent: `425` = 42.5%). Multi-core processes may exceed `1000`.
#[derive(Clone, Copy, Debug)]
pub struct ProcessCpuEntry<const N: usize = DEFAULT_RING_CAP> {
    pub active: bool,
    pub pid: u32,
    pub name: FixedLabel,
    pub cpu_permille: TelemetryRing<N>,
}

impl<const N: usize> ProcessCpuEntry<N> {
    pub const fn empty() -> Self {
        Self {
            active: false,
            pid: 0,
            name: FixedLabel::empty(),
            cpu_permille: TelemetryRing::new(),
        }
    }

    pub fn latest_cpu_permille(&self) -> u64 {
        self.cpu_permille.latest().unwrap_or(0)
    }

    pub fn stats(&self) -> PercentileStats {
        self.cpu_permille.stats()
    }
}

/// Thermal zone tracker in whole degrees Celsius with hysteresis alerting.
///
/// Hysteresis behavior:
/// - When `alert_active == false`: transitions to `true` when `temp_c >= high_c`.
/// - When `alert_active == true`: stays `true` until `temp_c <= clear_c`.
#[derive(Clone, Copy, Debug)]
pub struct ThermalZone<const N: usize = DEFAULT_RING_CAP> {
    pub active: bool,
    pub zone_id: u16,
    pub label: FixedLabel,
    pub current_c: i16,
    pub peak_c: i16,
    pub high_c: i16,
    pub clear_c: i16,
    pub alert_active: bool,
    pub alert_transitions: u32,
    /// Unsigned shifted history (`temp_c + 273`, Kelvin-shifted) for stats.
    history_shifted: TelemetryRing<N>,
}

/// Offset applied to signed Celsius values when storing in `TelemetryRing<u64>`.
const CELSIUS_OFFSET: i32 = 273;

impl<const N: usize> ThermalZone<N> {
    pub const fn empty() -> Self {
        Self {
            active: false,
            zone_id: 0,
            label: FixedLabel::empty(),
            current_c: 0,
            peak_c: i16::MIN,
            high_c: 85,
            clear_c: 75,
            alert_active: false,
            alert_transitions: 0,
            history_shifted: TelemetryRing::new(),
        }
    }

    /// Configure a thermal zone with hysteresis thresholds (`clear_c <= high_c`).
    pub fn configure(&mut self, zone_id: u16, label: &str, high_c: i16, clear_c: i16) {
        self.active = true;
        self.zone_id = zone_id;
        self.label = FixedLabel::from_str_trunc(label);
        self.high_c = high_c;
        self.clear_c = if clear_c <= high_c { clear_c } else { high_c };
        self.current_c = 0;
        self.peak_c = i16::MIN;
        self.alert_active = false;
        self.alert_transitions = 0;
        self.history_shifted.clear();
    }

    /// Record a temperature reading in °C and update hysteresis alert state.
    /// Returns the new `alert_active` state.
    pub fn record_temp(&mut self, temp_c: i16) -> bool {
        self.current_c = temp_c;
        if self.history_shifted.is_empty() || temp_c > self.peak_c {
            self.peak_c = temp_c;
        }
        let shifted = (temp_c as i32 + CELSIUS_OFFSET).max(0) as u64;
        self.history_shifted.push(shifted);

        let prev = self.alert_active;
        if !self.alert_active {
            if temp_c >= self.high_c {
                self.alert_active = true;
            }
        } else if temp_c <= self.clear_c {
            self.alert_active = false;
        }
        if self.alert_active != prev {
            self.alert_transitions = self.alert_transitions.saturating_add(1);
        }
        self.alert_active
    }

    /// Rolling temperature statistics converted back to signed °C.
    pub fn temp_stats_c(&self) -> ThermalStats {
        if self.history_shifted.is_empty() {
            return ThermalStats::default();
        }
        let st = self.history_shifted.stats();
        ThermalStats {
            count: st.count,
            min_c: (st.min as i32 - CELSIUS_OFFSET) as i16,
            max_c: (st.max as i32 - CELSIUS_OFFSET) as i16,
            avg_c: (st.avg as i32 - CELSIUS_OFFSET) as i16,
            p95_c: (st.p95 as i32 - CELSIUS_OFFSET) as i16,
            current_c: self.current_c,
            alert_active: self.alert_active,
        }
    }
}

/// Summary statistics for a [`ThermalZone`] in °C.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct ThermalStats {
    pub count: usize,
    pub min_c: i16,
    pub max_c: i16,
    pub avg_c: i16,
    pub p95_c: i16,
    pub current_c: i16,
    pub alert_active: bool,
}

/// NVMe SMART health telemetry snapshot and rolling history.
#[derive(Clone, Copy, Debug)]
pub struct NvmeSmart<const N: usize = DEFAULT_RING_CAP> {
    /// Percentage of rated endurance used (`0..=100`, may exceed 100 on over-used drives).
    pub wear_pct: u8,
    /// Composite controller temperature in °C.
    pub temp_c: i16,
    /// Raw NVMe SMART critical warning bitmask (0 = healthy).
    pub critical_warning: u8,
    /// Cumulative unrecovered media/data integrity errors.
    pub media_errors: u64,
    /// Cumulative power-on hours.
    pub power_on_hours: u64,
    /// Rolling history of NVMe temperature (shifted by +273 for unsigned stats).
    temp_history: TelemetryRing<N>,
    /// Rolling history of NVMe wear percentage.
    wear_history: TelemetryRing<N>,
}

impl<const N: usize> Default for NvmeSmart<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> NvmeSmart<N> {
    pub const fn new() -> Self {
        Self {
            wear_pct: 0,
            temp_c: 0,
            critical_warning: 0,
            media_errors: 0,
            power_on_hours: 0,
            temp_history: TelemetryRing::new(),
            wear_history: TelemetryRing::new(),
        }
    }

    /// Record a fresh NVMe SMART reading.
    pub fn update(
        &mut self,
        wear_pct: u8,
        temp_c: i16,
        critical_warning: u8,
        media_errors: u64,
        power_on_hours: u64,
    ) {
        self.wear_pct = wear_pct;
        self.temp_c = temp_c;
        self.critical_warning = critical_warning;
        self.media_errors = media_errors;
        self.power_on_hours = power_on_hours;
        let shifted = (temp_c as i32 + CELSIUS_OFFSET).max(0) as u64;
        self.temp_history.push(shifted);
        self.wear_history.push(wear_pct as u64);
    }

    /// Returns `true` if the drive reports any critical warning, media errors,
    /// wear >= 90%, or temperature >= 70°C.
    pub const fn needs_attention(&self) -> bool {
        self.critical_warning != 0
            || self.media_errors > 0
            || self.wear_pct >= 90
            || self.temp_c >= 70
    }

    /// Rolling NVMe temperature p95 in °C (0 if empty).
    pub fn temp_p95_c(&self) -> i16 {
        if self.temp_history.is_empty() {
            0
        } else {
            (self.temp_history.percentile(95) as i32 - CELSIUS_OFFSET) as i16
        }
    }

    /// Rolling NVMe wear percentage stats.
    pub fn wear_stats(&self) -> PercentileStats {
        self.wear_history.stats()
    }
}

/// Network RX/TX throughput telemetry summary.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct NetThroughputStats {
    pub rx_bps: PercentileStats,
    pub tx_bps: PercentileStats,
}

/// Unified fixed-capacity live telemetry aggregator for Mesh (`apps/monitor`).
#[derive(Clone, Copy, Debug)]
pub struct TelemetryHub<const N: usize = DEFAULT_RING_CAP> {
    /// Per-process CPU% (permille) trackers.
    pub processes: [ProcessCpuEntry<N>; MAX_PROCESSES],
    /// IPC messages per second.
    pub ipc_msgs_per_sec: TelemetryRing<N>,
    /// Kernel capability-cache hit rate in basis points (`0..=10_000`, where
    /// `9950` = 99.50%).
    pub cap_cache_hit_bps: TelemetryRing<N>,
    /// Memory utilization in permille (`0..=1000`).
    pub memory_util_permille: TelemetryRing<N>,
    /// Current memory pressure level.
    pub memory_pressure: MemoryPressure,
    /// Warning threshold for memory pressure (permille, default 750 = 75.0%).
    pub mem_warn_permille: u32,
    /// Critical threshold for memory pressure (permille, default 900 = 90.0%).
    pub mem_crit_permille: u32,
    /// Thermal zones with hysteresis alerting.
    pub thermal_zones: [ThermalZone<N>; MAX_THERMAL_ZONES],
    /// NVMe SMART health & temperature telemetry.
    pub nvme_smart: NvmeSmart<N>,
    /// Network RX throughput (bytes/sec).
    pub net_rx_bytes_per_sec: TelemetryRing<N>,
    /// Network TX throughput (bytes/sec).
    pub net_tx_bytes_per_sec: TelemetryRing<N>,
}

impl<const N: usize> Default for TelemetryHub<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> TelemetryHub<N> {
    /// Create a zero-initialized, const-constructible telemetry hub.
    pub const fn new() -> Self {
        Self {
            processes: [const { ProcessCpuEntry::empty() }; MAX_PROCESSES],
            ipc_msgs_per_sec: TelemetryRing::new(),
            cap_cache_hit_bps: TelemetryRing::new(),
            memory_util_permille: TelemetryRing::new(),
            memory_pressure: MemoryPressure::Nominal,
            mem_warn_permille: 750,
            mem_crit_permille: 900,
            thermal_zones: [const { ThermalZone::empty() }; MAX_THERMAL_ZONES],
            nvme_smart: NvmeSmart::new(),
            net_rx_bytes_per_sec: TelemetryRing::new(),
            net_tx_bytes_per_sec: TelemetryRing::new(),
        }
    }

    /// Record a per-process CPU% sample (in permille, e.g. `250` = 25.0%).
    ///
    /// Updates an existing slot matching `pid`, allocates a free slot if
    /// available, or evicts the lowest-latest-CPU slot when full.
    pub fn record_process_cpu(&mut self, pid: u32, name: &str, cpu_permille: u32) {
        if let Some(entry) = self.processes.iter_mut().find(|p| p.active && p.pid == pid) {
            if !name.is_empty() {
                entry.name = FixedLabel::from_str_trunc(name);
            }
            entry.cpu_permille.push(cpu_permille as u64);
            return;
        }
        if let Some(slot) = self.processes.iter_mut().find(|p| !p.active) {
            slot.active = true;
            slot.pid = pid;
            slot.name = FixedLabel::from_str_trunc(name);
            slot.cpu_permille.clear();
            slot.cpu_permille.push(cpu_permille as u64);
            return;
        }
        // Evict the slot with the lowest latest CPU usage.
        let mut victim_idx = 0usize;
        let mut min_cpu = u64::MAX;
        for (i, p) in self.processes.iter().enumerate() {
            let latest = p.latest_cpu_permille();
            if latest < min_cpu {
                min_cpu = latest;
                victim_idx = i;
            }
        }
        let slot = &mut self.processes[victim_idx];
        slot.active = true;
        slot.pid = pid;
        slot.name = FixedLabel::from_str_trunc(name);
        slot.cpu_permille.clear();
        slot.cpu_permille.push(cpu_permille as u64);
    }

    /// Look up a tracked process by PID.
    pub fn process(&self, pid: u32) -> Option<&ProcessCpuEntry<N>> {
        self.processes.iter().find(|p| p.active && p.pid == pid)
    }

    /// Remove a process slot by PID (e.g. when the process exits).
    pub fn remove_process(&mut self, pid: u32) -> bool {
        if let Some(slot) = self.processes.iter_mut().find(|p| p.active && p.pid == pid) {
            *slot = ProcessCpuEntry::empty();
            true
        } else {
            false
        }
    }

    /// Number of currently active tracked processes.
    pub fn active_process_count(&self) -> usize {
        self.processes.iter().filter(|p| p.active).count()
    }

    /// Record IPC throughput in messages/sec.
    pub fn record_ipc_rate(&mut self, msgs_per_sec: u64) {
        self.ipc_msgs_per_sec.push(msgs_per_sec);
    }

    /// Record kernel capability-cache hit rate in basis points (`0..=10_000`).
    /// Values above `10_000` are clamped to `10_000`.
    pub fn record_cap_cache_hit_bps(&mut self, hit_bps: u32) {
        self.cap_cache_hit_bps.push((hit_bps.min(10_000)) as u64);
    }

    /// Compute and record capability-cache hit rate directly from hits & lookups.
    pub fn record_cap_cache_counts(&mut self, hits: u64, total_lookups: u64) -> u32 {
        let bps = if total_lookups == 0 {
            10_000
        } else {
            ((hits.min(total_lookups) as u128 * 10_000) / total_lookups as u128) as u32
        };
        self.record_cap_cache_hit_bps(bps);
        bps
    }

    /// Configure memory pressure warning and critical thresholds (permille).
    pub fn set_memory_thresholds(&mut self, warn_permille: u32, crit_permille: u32) {
        let warn = warn_permille.min(1000);
        let crit = crit_permille.clamp(warn, 1000);
        self.mem_warn_permille = warn;
        self.mem_crit_permille = crit;
    }

    /// Record memory utilization in permille (`0..=1000`) and update
    /// [`memory_pressure`](Self::memory_pressure).
    pub fn record_memory_util(&mut self, util_permille: u32) -> MemoryPressure {
        let clamped = util_permille.min(1000);
        self.memory_util_permille.push(clamped as u64);
        self.memory_pressure =
            MemoryPressure::classify(clamped, self.mem_warn_permille, self.mem_crit_permille);
        self.memory_pressure
    }

    /// Register or reconfigure a thermal zone with hysteresis thresholds.
    /// Returns `true` if registered/updated, or `false` if all slots are full.
    pub fn register_thermal_zone(
        &mut self,
        zone_id: u16,
        label: &str,
        high_c: i16,
        clear_c: i16,
    ) -> bool {
        if let Some(z) = self
            .thermal_zones
            .iter_mut()
            .find(|z| z.active && z.zone_id == zone_id)
        {
            z.configure(zone_id, label, high_c, clear_c);
            return true;
        }
        if let Some(z) = self.thermal_zones.iter_mut().find(|z| !z.active) {
            z.configure(zone_id, label, high_c, clear_c);
            return true;
        }
        false
    }

    /// Record a temperature reading (°C) for `zone_id`.
    /// Returns `Some(alert_active)` if the zone exists, `None` otherwise.
    pub fn record_thermal(&mut self, zone_id: u16, temp_c: i16) -> Option<bool> {
        let z = self
            .thermal_zones
            .iter_mut()
            .find(|z| z.active && z.zone_id == zone_id)?;
        Some(z.record_temp(temp_c))
    }

    /// Borrow a thermal zone by ID.
    pub fn thermal_zone(&self, zone_id: u16) -> Option<&ThermalZone<N>> {
        self.thermal_zones
            .iter()
            .find(|z| z.active && z.zone_id == zone_id)
    }

    /// Returns `true` if any active thermal zone currently has an active alert.
    pub fn any_thermal_alert(&self) -> bool {
        self.thermal_zones
            .iter()
            .any(|z| z.active && z.alert_active)
    }

    /// Record NVMe SMART wear and temperature telemetry.
    pub fn record_nvme_smart(
        &mut self,
        wear_pct: u8,
        temp_c: i16,
        critical_warning: u8,
        media_errors: u64,
        power_on_hours: u64,
    ) {
        self.nvme_smart
            .update(wear_pct, temp_c, critical_warning, media_errors, power_on_hours);
    }

    /// Record network RX and TX throughput in bytes/sec.
    pub fn record_net_throughput(&mut self, rx_bytes_per_sec: u64, tx_bytes_per_sec: u64) {
        self.net_rx_bytes_per_sec.push(rx_bytes_per_sec);
        self.net_tx_bytes_per_sec.push(tx_bytes_per_sec);
    }

    /// Return p50/p95/p99 summary stats for IPC msgs/sec.
    pub fn ipc_stats(&self) -> PercentileStats {
        self.ipc_msgs_per_sec.stats()
    }

    /// Return p50/p95/p99 summary stats for kernel capability-cache hit rate (bps).
    pub fn cap_cache_stats(&self) -> PercentileStats {
        self.cap_cache_hit_bps.stats()
    }

    /// Return p50/p95/p99 summary stats for network RX and TX throughput.
    pub fn net_stats(&self) -> NetThroughputStats {
        NetThroughputStats {
            rx_bps: self.net_rx_bytes_per_sec.stats(),
            tx_bps: self.net_tx_bytes_per_sec.stats(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_buffer_wraparound_and_chronological_order() {
        let mut ring: TelemetryRing<4> = TelemetryRing::new();
        assert!(ring.is_empty());
        assert!(!ring.is_full());
        assert_eq!(ring.capacity(), 4);
        assert_eq!(ring.latest(), None);
        assert_eq!(ring.oldest(), None);

        for v in [10u64, 20, 30, 40, 50, 60] {
            ring.push(v);
        }
        assert!(ring.is_full());
        assert_eq!(ring.len(), 4);
        assert_eq!(ring.total_pushed(), 6);
        assert_eq!(ring.oldest(), Some(30));
        assert_eq!(ring.get(0), Some(30));
        assert_eq!(ring.get(1), Some(40));
        assert_eq!(ring.get(2), Some(50));
        assert_eq!(ring.get(3), Some(60));
        assert_eq!(ring.get(4), None);
        assert_eq!(ring.latest(), Some(60));

        ring.clear();
        assert!(ring.is_empty());
        assert_eq!(ring.total_pushed(), 0);
        assert_eq!(ring.stats(), PercentileStats::default());
    }

    #[test]
    fn p50_p95_p99_percentiles_exact_nearest_rank() {
        let mut ring: TelemetryRing<100> = TelemetryRing::new();
        // Push 1..=100 in scrambled order so sorting is genuinely exercised.
        for i in 0..100u64 {
            let v = ((i * 37) % 100) + 1;
            ring.push(v);
        }
        let st = ring.stats();
        assert_eq!(st.count, 100);
        assert_eq!(st.min, 1);
        assert_eq!(st.max, 100);
        assert_eq!(st.avg, 50); // 5050 / 100 = 50
        assert_eq!(st.p50, 50);
        assert_eq!(st.p95, 95);
        assert_eq!(st.p99, 99);

        // Single-element ring: all percentiles equal the single value.
        let mut single: TelemetryRing<8> = TelemetryRing::new();
        single.push(777);
        let sst = single.stats();
        assert_eq!(sst.p50, 777);
        assert_eq!(sst.p95, 777);
        assert_eq!(sst.p99, 777);
    }

    #[test]
    fn thermal_zone_hysteresis_alert_latching_and_release() {
        let mut hub: TelemetryHub<16> = TelemetryHub::new();
        assert!(hub.register_thermal_zone(0, "cpu-pkg", 85, 75));
        assert!(!hub.any_thermal_alert());

        // Below high threshold: no alert.
        assert_eq!(hub.record_thermal(0, 70), Some(false));
        assert_eq!(hub.record_thermal(0, 84), Some(false));
        assert!(!hub.any_thermal_alert());

        // Cross high threshold: alert latches on.
        assert_eq!(hub.record_thermal(0, 85), Some(true));
        assert!(hub.any_thermal_alert());

        // Drops into hysteresis band (76..84): alert stays latched.
        assert_eq!(hub.record_thermal(0, 82), Some(true));
        assert_eq!(hub.record_thermal(0, 76), Some(true));
        assert!(hub.any_thermal_alert());

        // Drops to clear threshold (75): alert clears.
        assert_eq!(hub.record_thermal(0, 75), Some(false));
        assert!(!hub.any_thermal_alert());

        // Rises back into hysteresis band (80 < 85): stays clear.
        assert_eq!(hub.record_thermal(0, 80), Some(false));
        assert!(!hub.any_thermal_alert());

        let z = hub.thermal_zone(0).unwrap();
        assert_eq!(z.peak_c, 85);
        assert_eq!(z.alert_transitions, 2);
        let st = z.temp_stats_c();
        assert_eq!(st.min_c, 70);
        assert_eq!(st.max_c, 85);
        assert_eq!(st.current_c, 80);
        assert!(!st.alert_active);
    }

    #[test]
    fn memory_pressure_levels_and_custom_thresholds() {
        let mut hub: TelemetryHub<16> = TelemetryHub::new();
        assert_eq!(hub.memory_pressure, MemoryPressure::Nominal);

        assert_eq!(hub.record_memory_util(500), MemoryPressure::Nominal);
        assert_eq!(hub.record_memory_util(749), MemoryPressure::Nominal);
        assert_eq!(hub.record_memory_util(750), MemoryPressure::Warning);
        assert_eq!(hub.record_memory_util(899), MemoryPressure::Warning);
        assert_eq!(hub.record_memory_util(900), MemoryPressure::Critical);
        assert_eq!(hub.record_memory_util(1200), MemoryPressure::Critical);
        assert_eq!(hub.memory_util_permille.latest(), Some(1000));

        hub.set_memory_thresholds(600, 800);
        assert_eq!(hub.record_memory_util(650), MemoryPressure::Warning);
        assert_eq!(hub.record_memory_util(800), MemoryPressure::Critical);
        assert_eq!(hub.memory_pressure.label(), "critical");
    }

    #[test]
    fn hub_tracks_processes_ipc_cap_cache_nvme_and_net_percentiles() {
        let mut hub: TelemetryHub<32> = TelemetryHub::new();

        // Per-process CPU%.
        hub.record_process_cpu(10, "compositor", 320);
        hub.record_process_cpu(10, "compositor", 480);
        hub.record_process_cpu(20, "sexnet", 150);
        assert_eq!(hub.active_process_count(), 2);
        let comp = hub.process(10).unwrap();
        assert_eq!(comp.name.as_str(), "compositor");
        assert_eq!(comp.latest_cpu_permille(), 480);
        assert_eq!(comp.stats().avg, 400);
        assert!(hub.remove_process(20));
        assert_eq!(hub.active_process_count(), 1);

        // IPC msgs/sec.
        for rate in [1000, 2000, 3000, 4000, 5000] {
            hub.record_ipc_rate(rate);
        }
        let ipc = hub.ipc_stats();
        assert_eq!(ipc.p50, 3000);
        assert_eq!(ipc.p95, 5000);
        assert_eq!(ipc.p99, 5000);

        // Kernel capability-cache hit rate (bps).
        let bps1 = hub.record_cap_cache_counts(995, 1000);
        assert_eq!(bps1, 9950);
        hub.record_cap_cache_hit_bps(9800);
        hub.record_cap_cache_hit_bps(12_000); // clamped to 10_000
        let cap = hub.cap_cache_stats();
        assert_eq!(cap.min, 9800);
        assert_eq!(cap.max, 10_000);
        assert_eq!(cap.p50, 9950);

        // NVMe SMART wear/temp.
        hub.record_nvme_smart(12, 44, 0, 0, 1200);
        assert!(!hub.nvme_smart.needs_attention());
        hub.record_nvme_smart(92, 72, 0x01, 2, 1201);
        assert!(hub.nvme_smart.needs_attention());
        assert_eq!(hub.nvme_smart.temp_p95_c(), 72);
        assert_eq!(hub.nvme_smart.wear_stats().max, 92);

        // Network RX/TX throughput percentiles.
        for i in 1..=20u64 {
            hub.record_net_throughput(i * 1_000_000, i * 250_000);
        }
        let net = hub.net_stats();
        assert_eq!(net.rx_bps.p50, 10_000_000);
        assert_eq!(net.rx_bps.p95, 19_000_000);
        assert_eq!(net.rx_bps.p99, 20_000_000);
        assert_eq!(net.tx_bps.p50, 2_500_000);
        assert_eq!(net.tx_bps.p95, 4_750_000);
        assert_eq!(net.tx_bps.p99, 5_000_000);
    }
}
