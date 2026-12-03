// SPDX-License-Identifier: GPL-3.0-only
//! Pure `#![no_std]` parallel `BOOT_DAG` organ startup wave planner (zero-heap, up to 32 organs).
//! Groups independent boot organs into parallel launch waves via Kahn's topological decomposition.

pub const MAX_ORGANS: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OrganSpec { pub deps_mask: u32, pub est_ms: u16 }

impl OrganSpec {
    pub const fn new(deps_mask: u32, est_ms: u16) -> Self { Self { deps_mask, est_ms } }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DagError { TooManyOrgans, SelfDependency(u8), OutOfRangeDep { organ: u8, dep: u8 }, Cycle }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BootPlan {
    waves: [u32; MAX_ORGANS],
    wave_count: u8, organ_count: u8,
    serial_ms: u32, critical_path_ms: u32, wave_barrier_ms: u32,
}

impl BootPlan {
    pub const fn wave_count(&self) -> usize { self.wave_count as usize }
    pub const fn organ_count(&self) -> usize { self.organ_count as usize }
    pub fn waves(&self) -> &[u32] { &self.waves[..self.wave_count as usize] }
    pub const fn wave(&self, idx: usize) -> u32 { if idx < self.wave_count as usize { self.waves[idx] } else { 0 } }
    pub const fn serial_ms(&self) -> u32 { self.serial_ms }
    pub const fn critical_path_ms(&self) -> u32 { self.critical_path_ms }
    pub const fn wave_barrier_ms(&self) -> u32 { self.wave_barrier_ms }
    /// Percentage of serial boot time saved by parallel critical-path execution (`0..=100`).
    pub const fn speedup_pct(&self) -> u8 {
        if self.serial_ms == 0 { return 0; }
        let saved = self.serial_ms.saturating_sub(self.critical_path_ms);
        ((saved as u64 * 100) / (self.serial_ms as u64)) as u8
    }
    pub const fn max_parallelism(&self) -> u8 {
        let (mut best, mut i) = (0u8, 0usize);
        while i < self.wave_count as usize {
            let c = self.waves[i].count_ones() as u8;
            if c > best { best = c; }
            i += 1;
        }
        best
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BootDag { organs: [OrganSpec; MAX_ORGANS], count: u8 }

impl BootDag {
    pub const fn new() -> Self { Self { organs: [OrganSpec::new(0, 0); MAX_ORGANS], count: 0 } }
    pub const fn len(&self) -> usize { self.count as usize }
    pub const fn is_empty(&self) -> bool { self.count == 0 }
    pub fn add(&mut self, deps_mask: u32, est_ms: u16) -> Result<u8, DagError> {
        let idx = self.count as usize;
        if idx >= MAX_ORGANS { return Err(DagError::TooManyOrgans); }
        self.organs[idx] = OrganSpec::new(deps_mask, est_ms);
        self.count += 1;
        Ok(idx as u8)
    }
    pub fn plan_waves(&self) -> Result<BootPlan, DagError> { plan_waves(&self.organs[..self.count as usize]) }
}

impl Default for BootDag { fn default() -> Self { Self::new() } }

/// Decompose `organs` into parallel launch waves via Kahn's topological sort.
pub fn plan_waves(organs: &[OrganSpec]) -> Result<BootPlan, DagError> {
    let n = organs.len();
    if n > MAX_ORGANS { return Err(DagError::TooManyOrgans); }
    let valid_mask: u32 = match n { 0 => 0, MAX_ORGANS => u32::MAX, _ => (1u32 << n) - 1 };
    let mut serial_ms = 0u32;
    for (i, spec) in organs.iter().enumerate() {
        if (spec.deps_mask & (1u32 << i)) != 0 { return Err(DagError::SelfDependency(i as u8)); }
        let bad = spec.deps_mask & !valid_mask;
        if bad != 0 { return Err(DagError::OutOfRangeDep { organ: i as u8, dep: bad.trailing_zeros() as u8 }); }
        serial_ms = serial_ms.saturating_add(spec.est_ms as u32);
    }
    let (mut waves, mut finish) = ([0u32; MAX_ORGANS], [0u32; MAX_ORGANS]);
    let (mut wave_count, mut done_mask, mut critical_path_ms, mut wave_barrier_ms) = (0u8, 0u32, 0u32, 0u32);
    while done_mask != valid_mask {
        let (mut wave_mask, mut wave_max_ms) = (0u32, 0u32);
        for (i, spec) in organs.iter().enumerate() {
            let bit = 1u32 << i;
            if (done_mask & bit) != 0 || (spec.deps_mask & !done_mask) != 0 { continue; }
            wave_mask |= bit;
            let (mut dep_finish, mut deps) = (0u32, spec.deps_mask);
            while deps != 0 {
                let d = deps.trailing_zeros() as usize;
                if finish[d] > dep_finish { dep_finish = finish[d]; }
                deps &= deps - 1;
            }
            finish[i] = dep_finish.saturating_add(spec.est_ms as u32);
            if finish[i] > critical_path_ms { critical_path_ms = finish[i]; }
            if (spec.est_ms as u32) > wave_max_ms { wave_max_ms = spec.est_ms as u32; }
        }
        if wave_mask == 0 { return Err(DagError::Cycle); }
        waves[wave_count as usize] = wave_mask;
        wave_count += 1;
        done_mask |= wave_mask;
        wave_barrier_ms = wave_barrier_ms.saturating_add(wave_max_ms);
    }
    Ok(BootPlan { waves, wave_count, organ_count: n as u8, serial_ms, critical_path_ms, wave_barrier_ms })
}
