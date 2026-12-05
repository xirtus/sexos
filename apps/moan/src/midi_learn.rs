// SPDX-License-Identifier: GPL-3.0-only
//! MIDI CC Learn Controller & Sidechain Routing Matrix (`#![no_std]`, zero-alloc lookup/DSP).
//!
//! Features:
//! - [`MidiLearnState`]: arm a target [`ParamId`], capture the next incoming MIDI
//!   `(channel, cc)`, persist the [`MidiCcMapping`] with `min`/`max` range, `bipolar`
//!   center-detent mode, and [`MappingCurve`] scaling (`Linear`, `Exponential`,
//!   `Logarithmic`, `SCurve`), and provide instant O(1) array-indexed lookup.
//! - [`SidechainMatrix`]: directed `source_bus -> target_bus` compressor key routing
//!   with per-route linear gain, high-pass filter cutoff (`hpf_hz`), strict cycle
//!   prevention (rejects both self-loops and transitive cycles), and zero-allocation
//!   audio-thread key-bus rendering.

use alloc::vec;
use alloc::vec::Vec;
use core::f32::consts::TAU;

use crate::synth_engine::{exp2_f32, DEFAULT_SAMPLE_RATE};

/// Number of MIDI channels (`0..16`).
pub const MIDI_CHANNELS: usize = 16;

/// Number of MIDI CC numbers per channel (`0..128`).
pub const MIDI_CC_COUNT: usize = 128;

const CC_TABLE_SIZE: usize = MIDI_CHANNELS * MIDI_CC_COUNT;
const UNMAPPED_SLOT: u16 = u16::MAX;

// ---------------------------------------------------------------------------
// Pure `core` (`no_std`) math helpers
// ---------------------------------------------------------------------------

const LOG2_E: f32 = 1.442_695_040_888_963_4;

/// Pure `no_std` base-2 logarithm (`log2(x)`) for `x > 0.0`, accurate to < 1e-6.
#[inline]
fn log2_f32(x: f32) -> f32 {
    if x <= 0.0 {
        return -126.0;
    }
    let bits = x.to_bits();
    let exp = ((bits >> 23) & 0xff) as i32 - 127;
    let m = f32::from_bits((bits & 0x007f_ffff) | 0x3f80_0000);
    // ln(m) = 2 * u * (1 + u^2/3 + u^4/5 + u^6/7) where u = (m - 1) / (m + 1)
    let u = (m - 1.0) / (m + 1.0);
    let u2 = u * u;
    let ln_m = 2.0 * u * (1.0 + u2 * (1.0 / 3.0 + u2 * (1.0 / 5.0 + u2 * (1.0 / 7.0))));
    exp as f32 + ln_m * LOG2_E
}

/// Pure `no_std` power function `base^exp` for `base >= 0.0`.
#[inline]
fn pow_f32(base: f32, exp: f32) -> f32 {
    if base <= 0.0 {
        return if exp == 0.0 { 1.0 } else { 0.0 };
    }
    if (exp - 1.0).abs() < 1e-7 {
        return base;
    }
    exp2_f32(exp * log2_f32(base))
}

// ---------------------------------------------------------------------------
// MIDI CC Learn Controller
// ---------------------------------------------------------------------------

/// Strongly typed automation / synth / mixer parameter identifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ParamId(pub u32);

/// Key uniquely identifying a MIDI Control Change source `(channel, cc)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CcKey {
    /// MIDI channel (`0..=15`).
    pub channel: u8,
    /// MIDI CC number (`0..=127`).
    pub cc: u8,
}

impl CcKey {
    /// Create a clamped `CcKey`.
    #[inline]
    pub const fn new(channel: u8, cc: u8) -> Self {
        Self {
            channel: channel & 0x0f,
            cc: cc & 0x7f,
        }
    }

    #[inline]
    const fn table_index(self) -> usize {
        (self.channel as usize) * MIDI_CC_COUNT + (self.cc as usize)
    }
}

/// Response curve applied when scaling a normalized MIDI CC value.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MappingCurve {
    /// 1:1 linear scaling.
    Linear,
    /// Power/exponential taper (`t^exponent`, e.g. `2.0` for fine low-end control).
    Exponential(f32),
    /// Logarithmic taper (`log2(1 + t)` — fast initial rise, finer upper range).
    Logarithmic,
    /// Smoothstep S-curve (`3t^2 - 2t^3`).
    SCurve,
}

impl MappingCurve {
    /// Apply curve shaping to a normalized value `t` in `[0.0, 1.0]`.
    #[inline]
    pub fn apply(self, t: f32) -> f32 {
        let t = t.clamp(0.0, 1.0);
        match self {
            Self::Linear => t,
            Self::Exponential(exp) => pow_f32(t, exp.max(0.05)),
            Self::Logarithmic => log2_f32(1.0 + t).clamp(0.0, 1.0),
            Self::SCurve => t * t * (3.0 - 2.0 * t),
        }
    }
}

/// A persisted mapping from a MIDI `(channel, cc)` source to a target [`ParamId`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MidiCcMapping {
    pub key: CcKey,
    pub param_id: ParamId,
    /// Output value at CC = 0 (or CC = 127 when inverted).
    pub min_value: f32,
    /// Output value at CC = 127 (or CC = 0 when inverted).
    pub max_value: f32,
    /// When `true`, CC 64 maps exactly to the midpoint `(min + max) * 0.5` with
    /// symmetric bipolar curve scaling across `0..=64` and `64..=127`.
    pub bipolar: bool,
    /// Scaling curve applied to the normalized CC value.
    pub curve: MappingCurve,
    /// Invert input direction (`0 <-> 127`).
    pub invert: bool,
}

impl MidiCcMapping {
    /// Create a linear unipolar mapping from `(channel, cc)` to `param_id`.
    pub const fn new(
        channel: u8,
        cc: u8,
        param_id: ParamId,
        min_value: f32,
        max_value: f32,
    ) -> Self {
        Self {
            key: CcKey::new(channel, cc),
            param_id,
            min_value,
            max_value,
            bipolar: false,
            curve: MappingCurve::Linear,
            invert: false,
        }
    }

    /// Map an incoming 7-bit MIDI CC value (`0..=127`) into `[min_value, max_value]`.
    #[inline]
    pub fn map_value(&self, cc_value: u8) -> f32 {
        let v = cc_value.min(127);
        if self.bipolar {
            let mut s = if v <= 64 {
                (v as f32 - 64.0) / 64.0
            } else {
                (v as f32 - 64.0) / 63.0
            };
            if self.invert {
                s = -s;
            }
            let mag = self.curve.apply(s.abs());
            let shaped = if s < 0.0 { -mag } else { mag };
            let mid = 0.5 * (self.min_value + self.max_value);
            let half = 0.5 * (self.max_value - self.min_value);
            mid + shaped * half
        } else {
            let mut t = v as f32 / 127.0;
            if self.invert {
                t = 1.0 - t;
            }
            let shaped = self.curve.apply(t);
            self.min_value + shaped * (self.max_value - self.min_value)
        }
    }
}

/// Target specification held while MIDI Learn is armed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LearnTarget {
    pub param_id: ParamId,
    pub min_value: f32,
    pub max_value: f32,
    pub bipolar: bool,
    pub curve: MappingCurve,
    pub invert: bool,
}

/// MIDI CC Learn controller with O(1) lookup table for real-time MIDI dispatch.
#[derive(Clone, Debug)]
pub struct MidiLearnState {
    armed: Option<LearnTarget>,
    mappings: Vec<MidiCcMapping>,
    /// Flat `16 * 128` lookup table mapping `(channel, cc)` -> index in `mappings`
    /// (`UNMAPPED_SLOT` if unbound).
    lookup_table: Vec<u16>,
}

impl Default for MidiLearnState {
    fn default() -> Self {
        Self::new()
    }
}

impl MidiLearnState {
    /// Create an empty, disarmed `MidiLearnState` with a pre-allocated O(1) lookup table.
    pub fn new() -> Self {
        Self {
            armed: None,
            mappings: Vec::new(),
            lookup_table: vec![UNMAPPED_SLOT; CC_TABLE_SIZE],
        }
    }

    /// Arm MIDI Learn for `param_id` with a linear unipolar `[min_value, max_value]` range.
    pub fn arm(&mut self, param_id: ParamId, min_value: f32, max_value: f32) {
        self.arm_with_options(
            param_id,
            min_value,
            max_value,
            false,
            MappingCurve::Linear,
            false,
        );
    }

    /// Arm MIDI Learn for `param_id` with full bipolar, curve, and invert options.
    pub fn arm_with_options(
        &mut self,
        param_id: ParamId,
        min_value: f32,
        max_value: f32,
        bipolar: bool,
        curve: MappingCurve,
        invert: bool,
    ) {
        self.armed = Some(LearnTarget {
            param_id,
            min_value,
            max_value,
            bipolar,
            curve,
            invert,
        });
    }

    /// Disarm MIDI Learn without modifying existing mappings.
    pub fn cancel_learn(&mut self) {
        self.armed = None;
    }

    /// Returns `true` if MIDI Learn is currently waiting to capture a CC.
    #[inline]
    pub const fn is_armed(&self) -> bool {
        self.armed.is_some()
    }

    /// Returns the currently armed [`ParamId`], if any.
    #[inline]
    pub fn armed_param(&self) -> Option<ParamId> {
        self.armed.map(|t| t.param_id)
    }

    /// Insert or overwrite a persisted [`MidiCcMapping`].
    pub fn insert_mapping(&mut self, mapping: MidiCcMapping) {
        let idx = mapping.key.table_index();
        let existing = self.lookup_table[idx];
        if existing != UNMAPPED_SLOT {
            self.mappings[existing as usize] = mapping;
        } else if self.mappings.len() < (UNMAPPED_SLOT as usize) {
            let slot = self.mappings.len() as u16;
            self.mappings.push(mapping);
            self.lookup_table[idx] = slot;
        }
    }

    /// Remove a mapping by `(channel, cc)`. Returns the removed mapping if it existed.
    pub fn remove_mapping(&mut self, channel: u8, cc: u8) -> Option<MidiCcMapping> {
        let key = CcKey::new(channel, cc);
        let idx = key.table_index();
        let slot = self.lookup_table[idx];
        if slot == UNMAPPED_SLOT {
            return None;
        }
        let slot_usize = slot as usize;
        self.lookup_table[idx] = UNMAPPED_SLOT;
        let removed = self.mappings.swap_remove(slot_usize);
        // If swap_remove moved the last element into `slot_usize`, update its lookup entry.
        if slot_usize < self.mappings.len() {
            let moved_idx = self.mappings[slot_usize].key.table_index();
            self.lookup_table[moved_idx] = slot;
        }
        Some(removed)
    }

    /// Remove all mappings targeting `param_id`. Returns the count removed.
    pub fn remove_by_param(&mut self, param_id: ParamId) -> usize {
        let mut removed = 0usize;
        let mut i = 0usize;
        while i < self.mappings.len() {
            if self.mappings[i].param_id == param_id {
                let key = self.mappings[i].key;
                self.remove_mapping(key.channel, key.cc);
                removed += 1;
            } else {
                i += 1;
            }
        }
        removed
    }

    /// Instant O(1), zero-allocation lookup of the mapping bound to `(channel, cc)`.
    #[inline]
    pub fn lookup(&self, channel: u8, cc: u8) -> Option<&MidiCcMapping> {
        let idx = CcKey::new(channel, cc).table_index();
        let slot = self.lookup_table[idx];
        if slot == UNMAPPED_SLOT {
            None
        } else {
            self.mappings.get(slot as usize)
        }
    }

    /// Process an incoming MIDI CC message `(channel, cc, value)`.
    ///
    /// - If armed, captures `(channel, cc)`, persists the mapping, disarms, and returns
    ///   `Some((param_id, scaled_value))`.
    /// - Otherwise, performs an O(1) lookup and returns `Some((param_id, scaled_value))`
    ///   if mapped, or `None` if unmapped.
    pub fn process_cc(&mut self, channel: u8, cc: u8, value: u8) -> Option<(ParamId, f32)> {
        if let Some(target) = self.armed.take() {
            let mapping = MidiCcMapping {
                key: CcKey::new(channel, cc),
                param_id: target.param_id,
                min_value: target.min_value,
                max_value: target.max_value,
                bipolar: target.bipolar,
                curve: target.curve,
                invert: target.invert,
            };
            let scaled = mapping.map_value(value);
            self.insert_mapping(mapping);
            return Some((mapping.param_id, scaled));
        }

        self.lookup(channel, cc)
            .map(|m| (m.param_id, m.map_value(value)))
    }

    /// Read-only slice of all persisted mappings (for serialization/UI).
    pub fn mappings(&self) -> &[MidiCcMapping] {
        &self.mappings
    }

    /// Replace all mappings from a persisted slice (e.g., on project load).
    pub fn load_mappings(&mut self, saved: &[MidiCcMapping]) {
        self.clear();
        for &m in saved {
            self.insert_mapping(m);
        }
    }

    /// Remove all mappings and disarm.
    pub fn clear(&mut self) {
        self.armed = None;
        self.mappings.clear();
        for slot in &mut self.lookup_table {
            *slot = UNMAPPED_SLOT;
        }
    }
}

// ---------------------------------------------------------------------------
// Sidechain Routing Matrix
// ---------------------------------------------------------------------------

/// Identifier of an audio bus in [`SidechainMatrix`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BusId(pub usize);

/// Errors returned when modifying [`SidechainMatrix`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SidechainError {
    /// Either `source` or `target` exceeds `bus_count`.
    InvalidBus,
    /// Adding this route would create a direct self-loop or transitive cycle.
    CycleDetected,
}

/// A single directed sidechain key route (`source -> target`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SidechainRoute {
    pub source: BusId,
    pub target: BusId,
    /// Linear key input gain applied to the source signal.
    pub gain: f32,
    /// High-pass filter cutoff frequency in Hz (`0.0` bypasses the HPF).
    pub hpf_hz: f32,
    /// Whether this route is currently active.
    pub enabled: bool,
    // Internal 1-pole HPF state & coefficient (zero-alloc DSP)
    hpf_alpha: f32,
    prev_in_l: f32,
    prev_out_l: f32,
    prev_in_r: f32,
    prev_out_r: f32,
}

impl SidechainRoute {
    fn new(source: BusId, target: BusId, gain: f32, hpf_hz: f32, sample_rate: f32) -> Self {
        let mut r = Self {
            source,
            target,
            gain: gain.max(0.0),
            hpf_hz: hpf_hz.max(0.0),
            enabled: true,
            hpf_alpha: 1.0,
            prev_in_l: 0.0,
            prev_out_l: 0.0,
            prev_in_r: 0.0,
            prev_out_r: 0.0,
        };
        r.update_hpf_coeff(sample_rate);
        r
    }

    fn update_hpf_coeff(&mut self, sample_rate: f32) {
        if self.hpf_hz <= 0.0 || sample_rate <= 0.0 {
            self.hpf_alpha = 1.0;
        } else {
            let fc = self.hpf_hz.clamp(5.0, sample_rate * 0.45);
            let rc = 1.0 / (TAU * fc);
            let dt = 1.0 / sample_rate;
            self.hpf_alpha = rc / (rc + dt);
        }
    }

    /// Reset internal HPF filter state.
    pub fn reset_filter(&mut self) {
        self.prev_in_l = 0.0;
        self.prev_out_l = 0.0;
        self.prev_in_r = 0.0;
        self.prev_out_r = 0.0;
    }

    /// Process one stereo sample through this route's HPF and gain.
    #[inline]
    fn process_sample(&mut self, in_l: f32, in_r: f32) -> (f32, f32) {
        if self.hpf_hz <= 0.0 {
            return (in_l * self.gain, in_r * self.gain);
        }
        let a = self.hpf_alpha;
        let out_l = a * (self.prev_out_l + in_l - self.prev_in_l);
        let out_r = a * (self.prev_out_r + in_r - self.prev_in_r);
        self.prev_in_l = in_l;
        self.prev_out_l = out_l;
        self.prev_in_r = in_r;
        self.prev_out_r = out_r;
        (out_l * self.gain, out_r * self.gain)
    }
}

/// Directed sidechain routing matrix with cycle prevention and zero-alloc key rendering.
#[derive(Clone, Debug)]
pub struct SidechainMatrix {
    bus_count: usize,
    sample_rate: f32,
    routes: Vec<SidechainRoute>,
}

impl SidechainMatrix {
    /// Create an empty sidechain matrix for `bus_count` buses at `sample_rate` Hz.
    pub fn new(bus_count: usize, sample_rate: f32) -> Self {
        Self {
            bus_count,
            sample_rate: if sample_rate > 0.0 {
                sample_rate
            } else {
                DEFAULT_SAMPLE_RATE
            },
            routes: Vec::new(),
        }
    }

    /// Total number of buses managed by this matrix.
    #[inline]
    pub const fn bus_count(&self) -> usize {
        self.bus_count
    }

    /// Read-only access to all configured routes.
    pub fn routes(&self) -> &[SidechainRoute] {
        &self.routes
    }

    /// Add or update a sidechain route `source -> target` with `gain` and `hpf_hz`.
    ///
    /// Rejects out-of-range buses with [`SidechainError::InvalidBus`], and rejects
    /// self-loops or transitive cycles (`source -> ... -> source`) with
    /// [`SidechainError::CycleDetected`].
    pub fn add_route(
        &mut self,
        source: BusId,
        target: BusId,
        gain: f32,
        hpf_hz: f32,
    ) -> Result<(), SidechainError> {
        if source.0 >= self.bus_count || target.0 >= self.bus_count {
            return Err(SidechainError::InvalidBus);
        }
        if source == target {
            return Err(SidechainError::CycleDetected);
        }

        // If the exact route already exists, update its parameters in place (topology unchanged).
        if let Some(existing) = self
            .routes
            .iter_mut()
            .find(|r| r.source == source && r.target == target)
        {
            existing.gain = gain.max(0.0);
            existing.hpf_hz = hpf_hz.max(0.0);
            existing.enabled = true;
            existing.update_hpf_coeff(self.sample_rate);
            return Ok(());
        }

        // Cycle check: if `source` is already reachable from `target`, adding `source -> target`
        // would close a directed cycle.
        if self.is_reachable(target, source) {
            return Err(SidechainError::CycleDetected);
        }

        self.routes.push(SidechainRoute::new(
            source,
            target,
            gain,
            hpf_hz,
            self.sample_rate,
        ));
        Ok(())
    }

    /// Remove a specific route `source -> target`. Returns `true` if removed.
    pub fn remove_route(&mut self, source: BusId, target: BusId) -> bool {
        if let Some(pos) = self
            .routes
            .iter()
            .position(|r| r.source == source && r.target == target)
        {
            self.routes.swap_remove(pos);
            true
        } else {
            false
        }
    }

    /// Enable or disable an existing route `source -> target`.
    pub fn set_route_enabled(&mut self, source: BusId, target: BusId, enabled: bool) -> bool {
        if let Some(r) = self
            .routes
            .iter_mut()
            .find(|r| r.source == source && r.target == target)
        {
            r.enabled = enabled;
            true
        } else {
            false
        }
    }

    /// Returns `true` if there is a directed path from `start` to `goal` through
    /// existing routes.
    pub fn is_reachable(&self, start: BusId, goal: BusId) -> bool {
        if start == goal {
            return true;
        }
        let mut visited = vec![false; self.bus_count];
        let mut stack = Vec::with_capacity(self.bus_count);
        visited[start.0] = true;
        stack.push(start);

        while let Some(curr) = stack.pop() {
            for r in &self.routes {
                if r.source == curr {
                    if r.target == goal {
                        return true;
                    }
                    if !visited[r.target.0] {
                        visited[r.target.0] = true;
                        stack.push(r.target);
                    }
                }
            }
        }
        false
    }

    /// Zero-allocation audio-thread rendering of the combined compressor key input
    /// for `target` bus.
    ///
    /// Clears `key_l`/`key_r` and sums all enabled sidechain routes whose destination
    /// is `target`, applying each route's HPF and linear gain.
    pub fn process_key_block(
        &mut self,
        target: BusId,
        bus_l: &[&[f32]],
        bus_r: &[&[f32]],
        key_l: &mut [f32],
        key_r: &mut [f32],
    ) {
        let len = key_l.len().min(key_r.len());
        for i in 0..len {
            key_l[i] = 0.0;
            key_r[i] = 0.0;
        }

        for route in &mut self.routes {
            if !route.enabled || route.target != target {
                continue;
            }
            let src_idx = route.source.0;
            let (Some(&src_l), Some(&src_r)) = (bus_l.get(src_idx), bus_r.get(src_idx)) else {
                continue;
            };
            let n = len.min(src_l.len()).min(src_r.len());
            for i in 0..n {
                let (kl, kr) = route.process_sample(src_l[i], src_r[i]);
                key_l[i] += kl;
                key_r[i] += kr;
            }
        }
    }

    /// Reset all route HPF states (e.g., on transport stop/seek).
    pub fn reset_filters(&mut self) {
        for r in &mut self.routes {
            r.reset_filter();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synth_engine::sin_f32;

    #[test]
    fn midi_learn_arm_capture_persist_and_instant_lookup() {
        let mut learn = MidiLearnState::new();
        let cutoff = ParamId(10);
        let pan = ParamId(11);

        assert!(!learn.is_armed());
        assert!(learn.lookup(0, 74).is_none());

        // Arm cutoff (20 Hz..20000 Hz, exponential curve)
        learn.arm_with_options(cutoff, 20.0, 20_000.0, false, MappingCurve::Exponential(2.0), false);
        assert!(learn.is_armed());
        assert_eq!(learn.armed_param(), Some(cutoff));

        // Capture channel 0, CC 74 at value 127 => disarms and returns max_value
        let res = learn.process_cc(0, 74, 127);
        assert!(!learn.is_armed());
        let (pid, val) = res.expect("capture should return mapped param");
        assert_eq!(pid, cutoff);
        assert!((val - 20_000.0).abs() < 1e-2, "got {}", val);

        // Instant lookup at midpoint (CC 64): with t^2 curve, t ~= 0.5039 => t^2 ~= 0.254
        let (pid_mid, val_mid) = learn.process_cc(0, 74, 64).unwrap();
        assert_eq!(pid_mid, cutoff);
        assert!(
            val_mid > 4_500.0 && val_mid < 5_600.0,
            "exponential midpoint expected ~5094, got {}",
            val_mid
        );

        // Arm bipolar pan (-1.0..1.0) on channel 2, CC 10
        learn.arm_with_options(pan, -1.0, 1.0, true, MappingCurve::Linear, false);
        let (p_center, v_center) = learn.process_cc(2, 10, 64).unwrap();
        assert_eq!(p_center, pan);
        assert!(
            v_center.abs() < 1e-6,
            "bipolar center CC 64 must map to 0.0, got {}",
            v_center
        );
        let (_, v_left) = learn.process_cc(2, 10, 0).unwrap();
        let (_, v_right) = learn.process_cc(2, 10, 127).unwrap();
        assert!((v_left - (-1.0)).abs() < 1e-6);
        assert!((v_right - 1.0).abs() < 1e-6);

        // Persist and reload into a fresh controller
        let saved = learn.mappings().to_vec();
        assert_eq!(saved.len(), 2);
        let mut restored = MidiLearnState::new();
        restored.load_mappings(&saved);
        assert!(restored.lookup(0, 74).is_some());
        assert!(restored.lookup(2, 10).is_some());

        // Remove mapping and verify swap_remove keeps remaining lookup intact
        assert!(restored.remove_mapping(0, 74).is_some());
        assert!(restored.lookup(0, 74).is_none());
        assert_eq!(restored.lookup(2, 10).unwrap().param_id, pan);
    }

    #[test]
    fn midi_mapping_curves_s_curve_and_logarithmic_are_monotonic_and_bounded() {
        let scurve = MidiCcMapping {
            key: CcKey::new(0, 1),
            param_id: ParamId(1),
            min_value: 0.0,
            max_value: 100.0,
            bipolar: false,
            curve: MappingCurve::SCurve,
            invert: false,
        };
        let log_map = MidiCcMapping {
            curve: MappingCurve::Logarithmic,
            ..scurve
        };

        let mut prev_s = -1.0f32;
        let mut prev_l = -1.0f32;
        for v in 0..=127u8 {
            let s = scurve.map_value(v);
            let l = log_map.map_value(v);
            assert!(s >= prev_s && s <= 100.0 + 1e-4);
            assert!(l >= prev_l && l <= 100.0 + 1e-4);
            prev_s = s;
            prev_l = l;
        }
        assert!(scurve.map_value(0).abs() < 1e-5);
        assert!((scurve.map_value(127) - 100.0).abs() < 1e-3);
        // Logarithmic rises faster than linear in the lower half (CC 32 -> t = 0.252, log2(1.252) ~= 0.324)
        assert!(log_map.map_value(32) > 30.0);
    }

    #[test]
    fn sidechain_matrix_rejects_self_loops_and_transitive_cycles() {
        let mut matrix = SidechainMatrix::new(4, 44_100.0);
        let b0 = BusId(0); // Kick
        let b1 = BusId(1); // Bass
        let b2 = BusId(2); // Pad
        let b3 = BusId(3); // FX

        // Out-of-bounds bus rejected
        assert_eq!(
            matrix.add_route(b0, BusId(4), 1.0, 80.0),
            Err(SidechainError::InvalidBus)
        );

        // Self-loop rejected
        assert_eq!(
            matrix.add_route(b0, b0, 1.0, 80.0),
            Err(SidechainError::CycleDetected)
        );

        // Valid DAG chain: b0 -> b1 -> b2 -> b3
        assert!(matrix.add_route(b0, b1, 1.0, 100.0).is_ok());
        assert!(matrix.add_route(b1, b2, 0.8, 120.0).is_ok());
        assert!(matrix.add_route(b2, b3, 0.5, 150.0).is_ok());

        // Direct back-edge b1 -> b0 rejected
        assert_eq!(
            matrix.add_route(b1, b0, 1.0, 80.0),
            Err(SidechainError::CycleDetected)
        );

        // Transitive cycle b3 -> b0 rejected
        assert_eq!(
            matrix.add_route(b3, b0, 1.0, 80.0),
            Err(SidechainError::CycleDetected)
        );

        // Updating an existing route succeeds without false cycle rejection
        assert!(matrix.add_route(b0, b1, 0.75, 200.0).is_ok());
        assert_eq!(matrix.routes().len(), 3);

        // Removing b1 -> b2 breaks the path b0 -> b3, so b3 -> b0 is now allowed
        assert!(matrix.remove_route(b1, b2));
        assert!(matrix.add_route(b3, b0, 1.0, 80.0).is_ok());
    }

    #[test]
    fn sidechain_matrix_hpf_attenuates_low_frequency_and_passes_high_frequency() {
        let sr = 44_100.0f32;
        let n = 1024usize;
        let mut matrix = SidechainMatrix::new(2, sr);
        // Route bus 0 -> bus 1 with 500 Hz HPF and unity gain
        matrix.add_route(BusId(0), BusId(1), 1.0, 500.0).unwrap();

        let zeros = vec![0.0f32; n];

        // 50 Hz sine (well below 500 Hz HPF cutoff)
        let low_sine: Vec<f32> = (0..n)
            .map(|i| sin_f32(TAU * 50.0 * (i as f32) / sr))
            .collect();
        let mut key_low_l = vec![0.0f32; n];
        let mut key_low_r = vec![0.0f32; n];
        matrix.process_key_block(
            BusId(1),
            &[&low_sine, &zeros],
            &[&low_sine, &zeros],
            &mut key_low_l,
            &mut key_low_r,
        );

        matrix.reset_filters();

        // 5000 Hz sine (well above 500 Hz HPF cutoff)
        let high_sine: Vec<f32> = (0..n)
            .map(|i| sin_f32(TAU * 5_000.0 * (i as f32) / sr))
            .collect();
        let mut key_high_l = vec![0.0f32; n];
        let mut key_high_r = vec![0.0f32; n];
        matrix.process_key_block(
            BusId(1),
            &[&high_sine, &zeros],
            &[&high_sine, &zeros],
            &mut key_high_l,
            &mut key_high_r,
        );

        // Measure steady-state RMS in the second half of each block
        let rms = |buf: &[f32]| -> f32 {
            let sum: f32 = buf[n / 2..].iter().map(|&x| x * x).sum();
            sum / (n / 2) as f32
        };
        let low_pow = rms(&key_low_l);
        let high_pow = rms(&key_high_l);
        assert!(
            high_pow > low_pow * 10.0,
            "500 Hz HPF should strongly attenuate 50 Hz vs 5 kHz (low_pow={}, high_pow={})",
            low_pow,
            high_pow
        );
    }
}
