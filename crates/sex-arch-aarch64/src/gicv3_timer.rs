// SPDX-License-Identifier: GPL-3.0-only
//! ARM GICv3 Interrupt Controller & ARMv8 Generic Architectural Timer Model.
//!
//! Pure `no_std` + `alloc`, `#![forbid(unsafe_code)]`, zero external crate
//! dependencies, pure integer arithmetic.
//!
//! Models:
//! - GICv3 Distributor (`Gicd`) for SPIs (`32..=1019`)
//! - GICv3 Redistributor (`Gicr`) per CPU for SGIs (`0..=15`) and PPIs (`16..=31`)
//! - GICv3 CPU Interface (`Icc`) with `ICC_PMR_EL1`, `ICC_IAR1_EL1`,
//!   `ICC_EOIR1_EL1`, and `ICC_SGI1R_EL1` SMP IPI routing
//! - ARMv8 Generic Architectural Timer (`ArchTimer`, `TimerFreqHz`) with
//!   `u128` overflow-safe tick/us/ns conversions, PPI `INTID 30` assertion,
//!   and 240 Hz (`4_166 us`) VSync tick pacing (`VsyncPacer240Hz`).

#![forbid(unsafe_code)]

extern crate alloc;

use alloc::vec;
use alloc::vec::Vec;

/// Minimum SGI interrupt ID (inclusive).
pub const SGI_MIN: u32 = 0;
/// Maximum SGI interrupt ID (inclusive).
pub const SGI_MAX: u32 = 15;

/// Minimum PPI interrupt ID (inclusive).
pub const PPI_MIN: u32 = 16;
/// Maximum PPI interrupt ID (inclusive).
pub const PPI_MAX: u32 = 31;

/// Minimum SPI interrupt ID (inclusive).
pub const SPI_MIN: u32 = 32;
/// Maximum SPI interrupt ID (inclusive).
pub const SPI_MAX: u32 = 1019;

/// Minimum spurious/special interrupt ID (inclusive).
pub const SPURIOUS_MIN: u32 = 1020;
/// Maximum spurious/special interrupt ID (inclusive).
pub const SPURIOUS_MAX: u32 = 1023;

/// Standard GICv3 spurious interrupt ID returned by `ICC_IAR1_EL1`.
pub const INTID_SPURIOUS: u32 = 1023;

/// ARMv8 Hypervisor Physical Timer PPI INTID.
pub const INTID_HYP_PHYS_TIMER: u32 = 26;
/// ARMv8 Virtual Timer PPI INTID.
pub const INTID_VIRT_TIMER: u32 = 27;
/// ARMv8 Secure Physical Timer PPI INTID.
pub const INTID_SECURE_PHYS_TIMER: u32 = 29;
/// ARMv8 Non-Secure EL1 Physical Timer PPI INTID.
pub const INTID_NON_SECURE_PHYS_TIMER: u32 = 30;

/// Number of per-CPU banked interrupts (16 SGI + 16 PPI).
pub const PRIVATE_IRQ_COUNT: usize = 32;
/// Number of Shared Peripheral Interrupts (`32..=1019`).
pub const SPI_COUNT: usize = (SPI_MAX - SPI_MIN + 1) as usize;

/// Default interrupt priority (lower numeric value = higher priority).
pub const DEFAULT_PRIORITY: u8 = 0xA0;
/// Idle / lowest possible priority value (masks nothing when in `ICC_PMR_EL1`).
pub const IDLE_PRIORITY: u8 = 0xFF;

/// Nominal 240 Hz VSync frame period in microseconds (`floor(1_000_000 / 240)`).
pub const VSYNC_240HZ_PERIOD_US: u64 = 4_166;
/// Target 240 Hz VSync refresh rate in Hertz.
pub const VSYNC_240HZ_RATE_HZ: u64 = 240;

/// GICv3 interrupt classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntKind {
    /// Software Generated Interrupt (`0..=15`).
    Sgi,
    /// Private Peripheral Interrupt (`16..=31`).
    Ppi,
    /// Shared Peripheral Interrupt (`32..=1019`).
    Spi,
    /// Special / Spurious interrupt ID (`1020..=1023`).
    Spurious,
}

/// Classify a GICv3 `INTID` into its architectural range.
pub const fn classify_intid(intid: u32) -> Option<IntKind> {
    match intid {
        SGI_MIN..=SGI_MAX => Some(IntKind::Sgi),
        PPI_MIN..=PPI_MAX => Some(IntKind::Ppi),
        SPI_MIN..=SPI_MAX => Some(IntKind::Spi),
        SPURIOUS_MIN..=SPURIOUS_MAX => Some(IntKind::Spurious),
        _ => None,
    }
}

/// Errors returned by GICv3 operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GicError {
    /// Interrupt ID is outside the valid range for the operation.
    InvalidIntId(u32),
    /// CPU index does not exist in this GICv3 instance.
    InvalidCpu(usize),
    /// `ICC_EOIR1_EL1` was written for an interrupt that is not currently active.
    NotActive(u32),
    /// `Sgi1r` specified an INTID outside `0..=15`.
    InvalidSgiId(u8),
}

/// Per-interrupt state shared by `Gicr` (SGI/PPI) and `Gicd` (SPI).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IrqLineState {
    pub enabled: bool,
    pub pending: bool,
    pub active: bool,
    pub priority: u8,
}

impl IrqLineState {
    pub const fn new() -> Self {
        Self {
            enabled: false,
            pending: false,
            active: false,
            priority: DEFAULT_PRIORITY,
        }
    }
}

impl Default for IrqLineState {
    fn default() -> Self {
        Self::new()
    }
}

/// SPI descriptor stored in the GICv3 Distributor (`Gicd`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpiState {
    pub line: IrqLineState,
    /// Target CPU index configured via `GICD_IROUTER<n>`.
    pub target_cpu: usize,
}

impl SpiState {
    pub const fn new() -> Self {
        Self {
            line: IrqLineState::new(),
            target_cpu: 0,
        }
    }
}

impl Default for SpiState {
    fn default() -> Self {
        Self::new()
    }
}

/// GICv3 Distributor (`GICD`) managing Shared Peripheral Interrupts (`32..=1019`).
#[derive(Debug, Clone)]
pub struct Gicd {
    /// `GICD_CTLR.EnableGrp1NS` (Non-Secure Group 1 enable).
    pub enable_group1_ns: bool,
    /// `GICD_CTLR.ARE_NS` (Affinity Routing Enable).
    pub affinity_routing: bool,
    spis: Vec<SpiState>,
}

impl Gicd {
    /// Create a new Distributor with Group 1 NS and affinity routing enabled.
    pub fn new() -> Self {
        Self {
            enable_group1_ns: true,
            affinity_routing: true,
            spis: vec![SpiState::new(); SPI_COUNT],
        }
    }

    fn spi_index(intid: u32) -> Result<usize, GicError> {
        if (SPI_MIN..=SPI_MAX).contains(&intid) {
            Ok((intid - SPI_MIN) as usize)
        } else {
            Err(GicError::InvalidIntId(intid))
        }
    }

    pub fn enable_spi(&mut self, intid: u32) -> Result<(), GicError> {
        let idx = Self::spi_index(intid)?;
        self.spis[idx].line.enabled = true;
        Ok(())
    }

    pub fn disable_spi(&mut self, intid: u32) -> Result<(), GicError> {
        let idx = Self::spi_index(intid)?;
        self.spis[idx].line.enabled = false;
        Ok(())
    }

    pub fn set_priority(&mut self, intid: u32, priority: u8) -> Result<(), GicError> {
        let idx = Self::spi_index(intid)?;
        self.spis[idx].line.priority = priority;
        Ok(())
    }

    pub fn priority(&self, intid: u32) -> Result<u8, GicError> {
        let idx = Self::spi_index(intid)?;
        Ok(self.spis[idx].line.priority)
    }

    pub fn set_target_cpu(&mut self, intid: u32, cpu_id: usize) -> Result<(), GicError> {
        let idx = Self::spi_index(intid)?;
        self.spis[idx].target_cpu = cpu_id;
        Ok(())
    }

    pub fn target_cpu(&self, intid: u32) -> Result<usize, GicError> {
        let idx = Self::spi_index(intid)?;
        Ok(self.spis[idx].target_cpu)
    }

    pub fn set_pending(&mut self, intid: u32) -> Result<(), GicError> {
        let idx = Self::spi_index(intid)?;
        self.spis[idx].line.pending = true;
        Ok(())
    }

    pub fn clear_pending(&mut self, intid: u32) -> Result<(), GicError> {
        let idx = Self::spi_index(intid)?;
        self.spis[idx].line.pending = false;
        Ok(())
    }

    pub fn state(&self, intid: u32) -> Result<SpiState, GicError> {
        let idx = Self::spi_index(intid)?;
        Ok(self.spis[idx])
    }

    /// Find the highest-priority enabled, pending, non-active SPI routed to `cpu_id`.
    fn highest_pending_for_cpu(&self, cpu_id: usize) -> Option<(u32, u8)> {
        if !self.enable_group1_ns {
            return None;
        }
        let mut best: Option<(u32, u8)> = None;
        for (offset, spi) in self.spis.iter().enumerate() {
            if spi.target_cpu == cpu_id
                && spi.line.enabled
                && spi.line.pending
                && !spi.line.active
            {
                let intid = SPI_MIN + offset as u32;
                let prio = spi.line.priority;
                let better = match best {
                    None => true,
                    Some((best_id, best_prio)) => {
                        prio < best_prio || (prio == best_prio && intid < best_id)
                    }
                };
                if better {
                    best = Some((intid, prio));
                }
            }
        }
        best
    }

    fn activate_spi(&mut self, intid: u32) -> Result<(), GicError> {
        let idx = Self::spi_index(intid)?;
        self.spis[idx].line.pending = false;
        self.spis[idx].line.active = true;
        Ok(())
    }

    fn deactivate_spi(&mut self, intid: u32) -> Result<(), GicError> {
        let idx = Self::spi_index(intid)?;
        if !self.spis[idx].line.active {
            return Err(GicError::NotActive(intid));
        }
        self.spis[idx].line.active = false;
        Ok(())
    }
}

impl Default for Gicd {
    fn default() -> Self {
        Self::new()
    }
}

/// GICv3 Redistributor (`GICR`) managing per-CPU SGIs (`0..=15`) and PPIs (`16..=31`).
#[derive(Debug, Clone)]
pub struct Gicr {
    pub cpu_id: usize,
    /// Packed MPIDR affinity `(aff3 << 24) | (aff2 << 16) | (aff1 << 8) | aff0`.
    pub affinity: u32,
    /// `GICR_WAKER.ProcessorSleep`.
    pub processor_sleep: bool,
    lines: [IrqLineState; PRIVATE_IRQ_COUNT],
}

impl Gicr {
    /// Create an awake Redistributor for `cpu_id` with default linear Aff0 affinity.
    pub fn new(cpu_id: usize) -> Self {
        Self {
            cpu_id,
            affinity: (cpu_id as u32) & 0xFF,
            processor_sleep: false,
            lines: [IrqLineState::new(); PRIVATE_IRQ_COUNT],
        }
    }

    /// Create a Redistributor with an explicit `(aff3, aff2, aff1, aff0)` affinity.
    pub fn with_affinity(cpu_id: usize, aff3: u8, aff2: u8, aff1: u8, aff0: u8) -> Self {
        let affinity = ((aff3 as u32) << 24)
            | ((aff2 as u32) << 16)
            | ((aff1 as u32) << 8)
            | (aff0 as u32);
        Self {
            cpu_id,
            affinity,
            processor_sleep: false,
            lines: [IrqLineState::new(); PRIVATE_IRQ_COUNT],
        }
    }

    pub const fn aff0(&self) -> u8 {
        (self.affinity & 0xFF) as u8
    }

    pub const fn aff1(&self) -> u8 {
        ((self.affinity >> 8) & 0xFF) as u8
    }

    pub const fn aff2(&self) -> u8 {
        ((self.affinity >> 16) & 0xFF) as u8
    }

    pub const fn aff3(&self) -> u8 {
        ((self.affinity >> 24) & 0xFF) as u8
    }

    fn line_index(intid: u32) -> Result<usize, GicError> {
        if intid < PRIVATE_IRQ_COUNT as u32 {
            Ok(intid as usize)
        } else {
            Err(GicError::InvalidIntId(intid))
        }
    }

    pub fn enable_irq(&mut self, intid: u32) -> Result<(), GicError> {
        let idx = Self::line_index(intid)?;
        self.lines[idx].enabled = true;
        Ok(())
    }

    pub fn disable_irq(&mut self, intid: u32) -> Result<(), GicError> {
        let idx = Self::line_index(intid)?;
        self.lines[idx].enabled = false;
        Ok(())
    }

    pub fn set_priority(&mut self, intid: u32, priority: u8) -> Result<(), GicError> {
        let idx = Self::line_index(intid)?;
        self.lines[idx].priority = priority;
        Ok(())
    }

    pub fn priority(&self, intid: u32) -> Result<u8, GicError> {
        let idx = Self::line_index(intid)?;
        Ok(self.lines[idx].priority)
    }

    pub fn set_pending(&mut self, intid: u32) -> Result<(), GicError> {
        let idx = Self::line_index(intid)?;
        self.lines[idx].pending = true;
        Ok(())
    }

    pub fn clear_pending(&mut self, intid: u32) -> Result<(), GicError> {
        let idx = Self::line_index(intid)?;
        self.lines[idx].pending = false;
        Ok(())
    }

    pub fn state(&self, intid: u32) -> Result<IrqLineState, GicError> {
        let idx = Self::line_index(intid)?;
        Ok(self.lines[idx])
    }

    /// Find the highest-priority enabled, pending, non-active SGI/PPI on this CPU.
    fn highest_pending(&self) -> Option<(u32, u8)> {
        if self.processor_sleep {
            return None;
        }
        let mut best: Option<(u32, u8)> = None;
        for (idx, line) in self.lines.iter().enumerate() {
            if line.enabled && line.pending && !line.active {
                let intid = idx as u32;
                let prio = line.priority;
                let better = match best {
                    None => true,
                    Some((best_id, best_prio)) => {
                        prio < best_prio || (prio == best_prio && intid < best_id)
                    }
                };
                if better {
                    best = Some((intid, prio));
                }
            }
        }
        best
    }

    fn activate(&mut self, intid: u32) -> Result<(), GicError> {
        let idx = Self::line_index(intid)?;
        self.lines[idx].pending = false;
        self.lines[idx].active = true;
        Ok(())
    }

    fn deactivate(&mut self, intid: u32) -> Result<(), GicError> {
        let idx = Self::line_index(intid)?;
        if !self.lines[idx].active {
            return Err(GicError::NotActive(intid));
        }
        self.lines[idx].active = false;
        Ok(())
    }
}

/// Decoded `ICC_SGI1R_EL1` Software Generated Interrupt register value.
///
/// Architectural bit layout:
/// - `[15:0]`  `TargetList` (bitmask of Aff0 targets `0..=15`)
/// - `[23:16]` `Aff1`
/// - `[27:24]` `INTID` (SGI `0..=15`)
/// - `[39:32]` `Aff2`
/// - `[40]`    `IRM` (0 = route to `TargetList`, 1 = all PEs except self)
/// - `[55:48]` `Aff3`
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sgi1r {
    pub target_list: u16,
    pub aff1: u8,
    pub intid: u8,
    pub aff2: u8,
    pub irm: bool,
    pub aff3: u8,
}

impl Sgi1r {
    /// Construct a targeted SGI (`IRM = 0`) to a bitmask of CPUs in `(aff3, aff2, aff1)`.
    pub fn targeted(intid: u8, target_list: u16) -> Result<Self, GicError> {
        if intid as u32 > SGI_MAX {
            return Err(GicError::InvalidSgiId(intid));
        }
        Ok(Self {
            target_list,
            aff1: 0,
            intid,
            aff2: 0,
            irm: false,
            aff3: 0,
        })
    }

    /// Construct a broadcast SGI (`IRM = 1`) routed to all CPUs except the sender.
    pub fn broadcast_others(intid: u8) -> Result<Self, GicError> {
        if intid as u32 > SGI_MAX {
            return Err(GicError::InvalidSgiId(intid));
        }
        Ok(Self {
            target_list: 0,
            aff1: 0,
            intid,
            aff2: 0,
            irm: true,
            aff3: 0,
        })
    }

    /// Encode into the 64-bit `ICC_SGI1R_EL1` system register representation.
    pub const fn to_raw(&self) -> u64 {
        (self.target_list as u64)
            | ((self.aff1 as u64) << 16)
            | (((self.intid & 0x0F) as u64) << 24)
            | ((self.aff2 as u64) << 32)
            | ((self.irm as u64) << 40)
            | ((self.aff3 as u64) << 48)
    }

    /// Decode from a 64-bit `ICC_SGI1R_EL1` system register value.
    pub const fn from_raw(raw: u64) -> Self {
        Self {
            target_list: (raw & 0xFFFF) as u16,
            aff1: ((raw >> 16) & 0xFF) as u8,
            intid: ((raw >> 24) & 0x0F) as u8,
            aff2: ((raw >> 32) & 0xFF) as u8,
            irm: ((raw >> 40) & 0x1) != 0,
            aff3: ((raw >> 48) & 0xFF) as u8,
        }
    }
}

/// Active interrupt entry tracked on a CPU's `ICC` running-priority stack.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ActiveIrq {
    intid: u32,
    priority: u8,
}

/// GICv3 CPU Interface (`ICC_*_EL1` system register state) for a single core.
#[derive(Debug, Clone)]
pub struct Icc {
    /// `ICC_PMR_EL1`: Interrupt Priority Mask Register.
    /// Only interrupts with strictly lower numeric priority (`prio < pmr`) are signaled.
    pmr: u8,
    /// `ICC_IGRPEN1_EL1`: Group 1 interrupt enable.
    igrpen1: bool,
    /// Stack of currently active interrupts (top = current running priority).
    active_stack: Vec<ActiveIrq>,
}

impl Icc {
    /// Create a CPU interface ready to accept all priorities (`PMR = 0xFF`, `IGRPEN1 = true`).
    pub fn new() -> Self {
        Self {
            pmr: IDLE_PRIORITY,
            igrpen1: true,
            active_stack: Vec::new(),
        }
    }

    /// Read `ICC_PMR_EL1`.
    pub const fn pmr(&self) -> u8 {
        self.pmr
    }

    /// Write `ICC_PMR_EL1`.
    pub fn set_pmr(&mut self, pmr: u8) {
        self.pmr = pmr;
    }

    /// Read `ICC_IGRPEN1_EL1`.
    pub const fn group1_enabled(&self) -> bool {
        self.igrpen1
    }

    /// Write `ICC_IGRPEN1_EL1`.
    pub fn set_group1_enabled(&mut self, enabled: bool) {
        self.igrpen1 = enabled;
    }

    /// Read `ICC_RPR_EL1` (Running Priority Register).
    /// Returns `0xFF` (`IDLE_PRIORITY`) when no interrupt is active.
    pub fn running_priority(&self) -> u8 {
        self.active_stack
            .last()
            .map(|entry| entry.priority)
            .unwrap_or(IDLE_PRIORITY)
    }

    /// Number of currently active (nested) interrupts on this CPU.
    pub fn active_depth(&self) -> usize {
        self.active_stack.len()
    }

    /// Effective priority threshold: an interrupt must have `prio < threshold`.
    fn effective_threshold(&self) -> u8 {
        let rpr = self.running_priority();
        if self.pmr < rpr { self.pmr } else { rpr }
    }

    fn push_active(&mut self, intid: u32, priority: u8) {
        self.active_stack.push(ActiveIrq { intid, priority });
    }

    fn pop_active(&mut self, intid: u32) -> bool {
        if let Some(pos) = self.active_stack.iter().rposition(|e| e.intid == intid) {
            self.active_stack.remove(pos);
            true
        } else {
            false
        }
    }
}

impl Default for Icc {
    fn default() -> Self {
        Self::new()
    }
}

/// Complete SMP-capable ARM GICv3 Interrupt Controller model.
#[derive(Debug, Clone)]
pub struct GicV3 {
    pub gicd: Gicd,
    gicrs: Vec<Gicr>,
    iccs: Vec<Icc>,
}

impl GicV3 {
    /// Construct a GICv3 cluster for `num_cpus` processing elements (`0..num_cpus`).
    pub fn new(num_cpus: usize) -> Self {
        let mut gicrs = Vec::with_capacity(num_cpus);
        let mut iccs = Vec::with_capacity(num_cpus);
        for cpu in 0..num_cpus {
            gicrs.push(Gicr::new(cpu));
            iccs.push(Icc::new());
        }
        Self {
            gicd: Gicd::new(),
            gicrs,
            iccs,
        }
    }

    pub fn cpu_count(&self) -> usize {
        self.gicrs.len()
    }

    pub fn gicr(&self, cpu_id: usize) -> Result<&Gicr, GicError> {
        self.gicrs.get(cpu_id).ok_or(GicError::InvalidCpu(cpu_id))
    }

    pub fn gicr_mut(&mut self, cpu_id: usize) -> Result<&mut Gicr, GicError> {
        self.gicrs
            .get_mut(cpu_id)
            .ok_or(GicError::InvalidCpu(cpu_id))
    }

    pub fn icc(&self, cpu_id: usize) -> Result<&Icc, GicError> {
        self.iccs.get(cpu_id).ok_or(GicError::InvalidCpu(cpu_id))
    }

    pub fn icc_mut(&mut self, cpu_id: usize) -> Result<&mut Icc, GicError> {
        self.iccs
            .get_mut(cpu_id)
            .ok_or(GicError::InvalidCpu(cpu_id))
    }

    /// Enable an interrupt (`0..=31` on `cpu_id`'s GICR; `32..=1019` on GICD).
    pub fn enable_irq(&mut self, cpu_id: usize, intid: u32) -> Result<(), GicError> {
        match classify_intid(intid) {
            Some(IntKind::Sgi | IntKind::Ppi) => self.gicr_mut(cpu_id)?.enable_irq(intid),
            Some(IntKind::Spi) => {
                if cpu_id >= self.gicrs.len() {
                    return Err(GicError::InvalidCpu(cpu_id));
                }
                self.gicd.enable_spi(intid)
            }
            _ => Err(GicError::InvalidIntId(intid)),
        }
    }

    /// Disable an interrupt (`0..=31` on `cpu_id`'s GICR; `32..=1019` on GICD).
    pub fn disable_irq(&mut self, cpu_id: usize, intid: u32) -> Result<(), GicError> {
        match classify_intid(intid) {
            Some(IntKind::Sgi | IntKind::Ppi) => self.gicr_mut(cpu_id)?.disable_irq(intid),
            Some(IntKind::Spi) => {
                if cpu_id >= self.gicrs.len() {
                    return Err(GicError::InvalidCpu(cpu_id));
                }
                self.gicd.disable_spi(intid)
            }
            _ => Err(GicError::InvalidIntId(intid)),
        }
    }

    /// Set interrupt priority (`0..=255`, lower = higher priority).
    pub fn set_priority(
        &mut self,
        cpu_id: usize,
        intid: u32,
        priority: u8,
    ) -> Result<(), GicError> {
        match classify_intid(intid) {
            Some(IntKind::Sgi | IntKind::Ppi) => {
                self.gicr_mut(cpu_id)?.set_priority(intid, priority)
            }
            Some(IntKind::Spi) => {
                if cpu_id >= self.gicrs.len() {
                    return Err(GicError::InvalidCpu(cpu_id));
                }
                self.gicd.set_priority(intid, priority)
            }
            _ => Err(GicError::InvalidIntId(intid)),
        }
    }

    /// Route an SPI (`32..=1019`) to `target_cpu`.
    pub fn route_spi(&mut self, intid: u32, target_cpu: usize) -> Result<(), GicError> {
        if target_cpu >= self.gicrs.len() {
            return Err(GicError::InvalidCpu(target_cpu));
        }
        self.gicd.set_target_cpu(intid, target_cpu)
    }

    /// Assert a pending interrupt (`0..=31` on `cpu_id`'s GICR; `32..=1019` on GICD).
    pub fn set_pending(&mut self, cpu_id: usize, intid: u32) -> Result<(), GicError> {
        match classify_intid(intid) {
            Some(IntKind::Sgi | IntKind::Ppi) => self.gicr_mut(cpu_id)?.set_pending(intid),
            Some(IntKind::Spi) => self.gicd.set_pending(intid),
            _ => Err(GicError::InvalidIntId(intid)),
        }
    }

    /// Set `ICC_PMR_EL1` for `cpu_id`.
    pub fn set_pmr(&mut self, cpu_id: usize, pmr: u8) -> Result<(), GicError> {
        self.icc_mut(cpu_id)?.set_pmr(pmr);
        Ok(())
    }

    /// Peek the highest-priority deliverable interrupt for `cpu_id` without acknowledging it.
    pub fn highest_pending_irq(&self, cpu_id: usize) -> Result<Option<(u32, u8)>, GicError> {
        let icc = self.icc(cpu_id)?;
        if !icc.group1_enabled() {
            return Ok(None);
        }
        let threshold = icc.effective_threshold();
        let gicr_best = self.gicr(cpu_id)?.highest_pending();
        let gicd_best = self.gicd.highest_pending_for_cpu(cpu_id);

        let candidate = match (gicr_best, gicd_best) {
            (None, None) => None,
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (Some((id_a, prio_a)), Some((id_b, prio_b))) => {
                if prio_a < prio_b || (prio_a == prio_b && id_a < id_b) {
                    Some((id_a, prio_a))
                } else {
                    Some((id_b, prio_b))
                }
            }
        };

        Ok(candidate.filter(|&(_, prio)| prio < threshold))
    }

    /// Read `ICC_IAR1_EL1` (Interrupt Acknowledge Register 1) on `cpu_id`.
    ///
    /// Returns the highest-priority enabled pending interrupt strictly above
    /// `ICC_PMR_EL1` and the current running priority, transitioning it to active.
    /// Returns `INTID_SPURIOUS` (`1023`) when no interrupt is eligible.
    pub fn read_iar1(&mut self, cpu_id: usize) -> Result<u32, GicError> {
        let Some((intid, prio)) = self.highest_pending_irq(cpu_id)? else {
            return Ok(INTID_SPURIOUS);
        };

        match classify_intid(intid) {
            Some(IntKind::Sgi | IntKind::Ppi) => {
                self.gicr_mut(cpu_id)?.activate(intid)?;
            }
            Some(IntKind::Spi) => {
                self.gicd.activate_spi(intid)?;
            }
            _ => return Ok(INTID_SPURIOUS),
        }

        self.icc_mut(cpu_id)?.push_active(intid, prio);
        Ok(intid)
    }

    /// Write `ICC_EOIR1_EL1` (End of Interrupt Register 1) on `cpu_id`.
    ///
    /// Clears the active state of `intid` and drops its running priority.
    /// Spurious IDs (`1020..=1023`) are ignored as a no-op per GICv3 spec.
    pub fn write_eoir1(&mut self, cpu_id: usize, intid: u32) -> Result<(), GicError> {
        if cpu_id >= self.iccs.len() {
            return Err(GicError::InvalidCpu(cpu_id));
        }
        match classify_intid(intid) {
            Some(IntKind::Spurious) => Ok(()),
            Some(IntKind::Sgi | IntKind::Ppi) => {
                self.gicr_mut(cpu_id)?.deactivate(intid)?;
                self.icc_mut(cpu_id)?.pop_active(intid);
                Ok(())
            }
            Some(IntKind::Spi) => {
                self.gicd.deactivate_spi(intid)?;
                self.icc_mut(cpu_id)?.pop_active(intid);
                Ok(())
            }
            None => Err(GicError::InvalidIntId(intid)),
        }
    }

    /// Write `ICC_SGI1R_EL1` from `sender_cpu` to dispatch inter-processor SGIs (`0..=15`).
    ///
    /// Returns the number of target CPUs whose Redistributor had the SGI marked pending.
    pub fn write_sgi1r(&mut self, sender_cpu: usize, sgi: Sgi1r) -> Result<usize, GicError> {
        if sender_cpu >= self.gicrs.len() {
            return Err(GicError::InvalidCpu(sender_cpu));
        }
        if sgi.intid as u32 > SGI_MAX {
            return Err(GicError::InvalidSgiId(sgi.intid));
        }

        let mut delivered = 0usize;
        for (cpu_id, gicr) in self.gicrs.iter_mut().enumerate() {
            let matched = if sgi.irm {
                cpu_id != sender_cpu
            } else {
                let aff0 = gicr.aff0();
                gicr.aff3() == sgi.aff3
                    && gicr.aff2() == sgi.aff2
                    && gicr.aff1() == sgi.aff1
                    && aff0 < 16
                    && ((sgi.target_list & (1u16 << aff0)) != 0)
            };
            if matched {
                gicr.set_pending(sgi.intid as u32)?;
                delivered += 1;
            }
        }
        Ok(delivered)
    }
}

/// ARMv8 Generic Timer counter frequency (`CNTFRQ_EL0`) in Hertz.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct TimerFreqHz(pub u64);

impl TimerFreqHz {
    /// Apple Silicon (M1–M5) `CNTFRQ_EL0` = 24 MHz.
    pub const APPLE_SILICON_24MHZ: Self = Self(24_000_000);
    /// QEMU `virt` machine `CNTFRQ_EL0` = 62.5 MHz.
    pub const QEMU_VIRT_62_5MHZ: Self = Self(62_500_000);
    /// Common 100 MHz reference counter.
    pub const REF_100MHZ: Self = Self(100_000_000);

    /// Construct a validated non-zero timer frequency.
    pub const fn new(hz: u64) -> Option<Self> {
        if hz == 0 { None } else { Some(Self(hz)) }
    }

    /// Raw frequency in Hertz.
    pub const fn hz(self) -> u64 {
        self.0
    }

    /// Convert timer ticks to nanoseconds using overflow-safe `u128` integer math.
    ///
    /// Saturates at `u64::MAX` if the exact result exceeds `u64::MAX`.
    pub const fn ticks_to_ns(self, ticks: u64) -> u64 {
        let num = (ticks as u128) * 1_000_000_000u128;
        let ns = num / (self.0 as u128);
        if ns > u64::MAX as u128 {
            u64::MAX
        } else {
            ns as u64
        }
    }

    /// Convert nanoseconds to timer ticks using overflow-safe `u128` integer math.
    ///
    /// Saturates at `u64::MAX` if the exact result exceeds `u64::MAX`.
    pub const fn ns_to_ticks(self, ns: u64) -> u64 {
        let num = (ns as u128) * (self.0 as u128);
        let ticks = num / 1_000_000_000u128;
        if ticks > u64::MAX as u128 {
            u64::MAX
        } else {
            ticks as u64
        }
    }

    /// Convert timer ticks to microseconds using overflow-safe `u128` integer math.
    ///
    /// Saturates at `u64::MAX` if the exact result exceeds `u64::MAX`.
    pub const fn ticks_to_us(self, ticks: u64) -> u64 {
        let num = (ticks as u128) * 1_000_000u128;
        let us = num / (self.0 as u128);
        if us > u64::MAX as u128 {
            u64::MAX
        } else {
            us as u64
        }
    }

    /// Convert microseconds to timer ticks using overflow-safe `u128` integer math.
    ///
    /// Saturates at `u64::MAX` if the exact result exceeds `u64::MAX`.
    pub const fn us_to_ticks(self, us: u64) -> u64 {
        let num = (us as u128) * (self.0 as u128);
        let ticks = num / 1_000_000u128;
        if ticks > u64::MAX as u128 {
            u64::MAX
        } else {
            ticks as u64
        }
    }
}

/// ARMv8 Generic Architectural Timer (Non-Secure EL1 Physical Timer).
///
/// Models `CNTFRQ_EL0`, `CNTPCT_EL0`, `CNTP_CVAL_EL0`, and `CNTP_CTL_EL0`,
/// asserting PPI `INTID 30` (`INTID_NON_SECURE_PHYS_TIMER`) when enabled,
/// unmasked, and `CNTPCT_EL0 >= CNTP_CVAL_EL0`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArchTimer {
    freq: TimerFreqHz,
    cntpct_el0: u64,
    cntp_cval_el0: u64,
    enable: bool,
    imask: bool,
}

impl ArchTimer {
    /// Create a new timer at tick 0 with `CNTFRQ_EL0 = freq`, disabled.
    pub const fn new(freq: TimerFreqHz) -> Self {
        Self {
            freq,
            cntpct_el0: 0,
            cntp_cval_el0: 0,
            enable: false,
            imask: false,
        }
    }

    /// Read `CNTFRQ_EL0`.
    pub const fn freq(&self) -> TimerFreqHz {
        self.freq
    }

    /// Read `CNTPCT_EL0` (physical counter value in ticks).
    pub const fn counter(&self) -> u64 {
        self.cntpct_el0
    }

    /// Read `CNTP_CVAL_EL0` (64-bit compare value / deadline in ticks).
    pub const fn deadline(&self) -> u64 {
        self.cntp_cval_el0
    }

    /// Advance `CNTPCT_EL0` by `delta_ticks` (saturating).
    pub fn advance_ticks(&mut self, delta_ticks: u64) {
        self.cntpct_el0 = self.cntpct_el0.saturating_add(delta_ticks);
    }

    /// Advance `CNTPCT_EL0` by `delta_us` microseconds converted at `CNTFRQ_EL0`.
    pub fn advance_us(&mut self, delta_us: u64) {
        let ticks = self.freq.us_to_ticks(delta_us);
        self.advance_ticks(ticks);
    }

    /// Set `CNTPCT_EL0` directly.
    pub fn set_counter(&mut self, ticks: u64) {
        self.cntpct_el0 = ticks;
    }

    /// Program an absolute tick deadline (`CNTP_CVAL_EL0`), enabling and unmasking the timer.
    pub fn set_deadline_ticks(&mut self, deadline_ticks: u64) {
        self.cntp_cval_el0 = deadline_ticks;
        self.enable = true;
        self.imask = false;
    }

    /// Program a relative countdown in ticks from the current `CNTPCT_EL0`.
    pub fn set_countdown_ticks(&mut self, delta_ticks: u64) {
        let deadline = self.cntpct_el0.saturating_add(delta_ticks);
        self.set_deadline_ticks(deadline);
    }

    /// Program a relative countdown in microseconds from the current `CNTPCT_EL0`.
    pub fn set_countdown_us(&mut self, us: u64) {
        let delta_ticks = self.freq.us_to_ticks(us);
        self.set_countdown_ticks(delta_ticks);
    }

    /// Schedule a single nominal 240 Hz VSync tick (`4_166 us`).
    pub fn schedule_vsync_240hz_us(&mut self) {
        self.set_countdown_us(VSYNC_240HZ_PERIOD_US);
    }

    /// Set `CNTP_CTL_EL0.IMASK` (true masks IRQ output without clearing timer condition).
    pub fn set_masked(&mut self, masked: bool) {
        self.imask = masked;
    }

    /// Disable the timer (`CNTP_CTL_EL0.ENABLE = 0`).
    pub fn disable(&mut self) {
        self.enable = false;
    }

    /// Whether the timer condition `ENABLE && (CNTPCT_EL0 >= CNTP_CVAL_EL0)` is met (`ISTATUS`).
    pub const fn is_condition_met(&self) -> bool {
        self.enable && self.cntpct_el0 >= self.cntp_cval_el0
    }

    /// Whether the timer IRQ output line to the GIC is currently asserted.
    pub const fn irq_asserted(&self) -> bool {
        self.is_condition_met() && !self.imask
    }

    /// Read `CNTP_CTL_EL0` bitmask (`bit 0 = ENABLE`, `bit 1 = IMASK`, `bit 2 = ISTATUS`).
    pub const fn cntp_ctl_el0(&self) -> u64 {
        (self.enable as u64)
            | ((self.imask as u64) << 1)
            | ((self.is_condition_met() as u64) << 2)
    }

    /// Poll the timer and assert PPI `INTID 30` on `cpu_id`'s GICv3 Redistributor when due.
    ///
    /// Returns `Ok(Some(30))` if the timer IRQ is asserted, or `Ok(None)` otherwise.
    pub fn poll_irq(&self, gic: &mut GicV3, cpu_id: usize) -> Result<Option<u32>, GicError> {
        if self.irq_asserted() {
            gic.set_pending(cpu_id, INTID_NON_SECURE_PHYS_TIMER)?;
            Ok(Some(INTID_NON_SECURE_PHYS_TIMER))
        } else {
            Ok(None)
        }
    }
}

/// Zero-drift 240 Hz (`4_166.666... us`) VSync tick pacing helper.
///
/// Uses pure integer Bresenham/rational remainder accumulation (`freq / 240`
/// plus remainder modulo `240`) so that 240 frames span *exact* `CNTFRQ_EL0`
/// ticks (1.000000 s) with zero cumulative drift for any timer frequency.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VsyncPacer240Hz {
    freq: TimerFreqHz,
    base_ticks_per_frame: u64,
    rem_per_frame: u64,
    rem_accum: u64,
    next_deadline: u64,
    frames_scheduled: u64,
}

impl VsyncPacer240Hz {
    /// Create a 240 Hz VSync pacer anchored at `start_ticks`.
    pub const fn new(freq: TimerFreqHz, start_ticks: u64) -> Self {
        Self {
            freq,
            base_ticks_per_frame: freq.0 / VSYNC_240HZ_RATE_HZ,
            rem_per_frame: freq.0 % VSYNC_240HZ_RATE_HZ,
            rem_accum: 0,
            next_deadline: start_ticks,
            frames_scheduled: 0,
        }
    }

    /// Nominal microsecond period (`4_166 us`).
    pub const fn nominal_period_us(&self) -> u64 {
        VSYNC_240HZ_PERIOD_US
    }

    /// Total number of 240 Hz VSync frames armed so far.
    pub const fn frames_scheduled(&self) -> u64 {
        self.frames_scheduled
    }

    /// Frequency this pacer is configured for.
    pub const fn freq(&self) -> TimerFreqHz {
        self.freq
    }

    /// Compute the exact integer tick step for the next 240 Hz frame.
    pub fn next_frame_ticks(&mut self) -> u64 {
        self.rem_accum += self.rem_per_frame;
        let extra = if self.rem_accum >= VSYNC_240HZ_RATE_HZ {
            self.rem_accum -= VSYNC_240HZ_RATE_HZ;
            1
        } else {
            0
        };
        self.base_ticks_per_frame + extra
    }

    /// Advance the pacer by one 240 Hz frame and arm `timer`'s absolute deadline.
    ///
    /// Returns the newly programmed `CNTP_CVAL_EL0` deadline in ticks.
    pub fn arm_next(&mut self, timer: &mut ArchTimer) -> u64 {
        let step = self.next_frame_ticks();
        self.next_deadline = self.next_deadline.saturating_add(step);
        self.frames_scheduled = self.frames_scheduled.saturating_add(1);
        timer.set_deadline_ticks(self.next_deadline);
        self.next_deadline
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intid_classification_ranges() {
        assert_eq!(classify_intid(0), Some(IntKind::Sgi));
        assert_eq!(classify_intid(15), Some(IntKind::Sgi));
        assert_eq!(classify_intid(16), Some(IntKind::Ppi));
        assert_eq!(classify_intid(INTID_VIRT_TIMER), Some(IntKind::Ppi));
        assert_eq!(classify_intid(INTID_NON_SECURE_PHYS_TIMER), Some(IntKind::Ppi));
        assert_eq!(classify_intid(31), Some(IntKind::Ppi));
        assert_eq!(classify_intid(32), Some(IntKind::Spi));
        assert_eq!(classify_intid(1019), Some(IntKind::Spi));
        assert_eq!(classify_intid(1020), Some(IntKind::Spurious));
        assert_eq!(classify_intid(INTID_SPURIOUS), Some(IntKind::Spurious));
        assert_eq!(classify_intid(1024), None);
    }

    #[test]
    fn sgi_ppi_spi_routing_and_cpu_isolation() {
        let mut gic = GicV3::new(2);

        // Per-CPU PPI 30 on CPU 0 must not leak to CPU 1.
        gic.enable_irq(0, INTID_NON_SECURE_PHYS_TIMER).unwrap();
        gic.enable_irq(1, INTID_NON_SECURE_PHYS_TIMER).unwrap();
        gic.set_pending(0, INTID_NON_SECURE_PHYS_TIMER).unwrap();

        assert_eq!(gic.read_iar1(1).unwrap(), INTID_SPURIOUS);
        assert_eq!(gic.read_iar1(0).unwrap(), INTID_NON_SECURE_PHYS_TIMER);
        gic.write_eoir1(0, INTID_NON_SECURE_PHYS_TIMER).unwrap();

        // SPI 64 routed to CPU 1 must only be delivered to CPU 1.
        gic.route_spi(64, 1).unwrap();
        gic.enable_irq(1, 64).unwrap();
        gic.set_pending(0, 64).unwrap();

        assert_eq!(gic.read_iar1(0).unwrap(), INTID_SPURIOUS);
        assert_eq!(gic.read_iar1(1).unwrap(), 64);
        gic.write_eoir1(1, 64).unwrap();
    }

    #[test]
    fn priority_arbitration_and_tie_breaking() {
        let mut gic = GicV3::new(1);

        // Enable SGI 5 (prio 0x30), PPI 27 (prio 0x30), PPI 30 (prio 0x10), SPI 100 (prio 0x80).
        gic.enable_irq(0, 5).unwrap();
        gic.enable_irq(0, INTID_VIRT_TIMER).unwrap();
        gic.enable_irq(0, INTID_NON_SECURE_PHYS_TIMER).unwrap();
        gic.route_spi(100, 0).unwrap();
        gic.enable_irq(0, 100).unwrap();

        gic.set_priority(0, 5, 0x30).unwrap();
        gic.set_priority(0, INTID_VIRT_TIMER, 0x30).unwrap();
        gic.set_priority(0, INTID_NON_SECURE_PHYS_TIMER, 0x10).unwrap();
        gic.set_priority(0, 100, 0x80).unwrap();

        gic.set_pending(0, 100).unwrap();
        gic.set_pending(0, INTID_VIRT_TIMER).unwrap();
        gic.set_pending(0, 5).unwrap();
        gic.set_pending(0, INTID_NON_SECURE_PHYS_TIMER).unwrap();

        // Expected order: PPI 30 (0x10) -> SGI 5 (0x30, lower ID) -> PPI 27 (0x30) -> SPI 100 (0x80).
        for expected in [INTID_NON_SECURE_PHYS_TIMER, 5, INTID_VIRT_TIMER, 100] {
            assert_eq!(gic.read_iar1(0).unwrap(), expected);
            gic.write_eoir1(0, expected).unwrap();
        }
        assert_eq!(gic.read_iar1(0).unwrap(), INTID_SPURIOUS);
    }

    #[test]
    fn icc_pmr_el1_priority_masking() {
        let mut gic = GicV3::new(1);

        gic.enable_irq(0, 3).unwrap();
        gic.enable_irq(0, 27).unwrap();
        gic.set_priority(0, 3, 0x40).unwrap();
        gic.set_priority(0, 27, 0x80).unwrap();
        gic.set_pending(0, 3).unwrap();
        gic.set_pending(0, 27).unwrap();

        // PMR = 0x40 masks both (requires strictly prio < PMR).
        gic.set_pmr(0, 0x40).unwrap();
        assert_eq!(gic.read_iar1(0).unwrap(), INTID_SPURIOUS);

        // PMR = 0x50 unmasks SGI 3 (0x40 < 0x50), keeps PPI 27 (0x80) masked.
        gic.set_pmr(0, 0x50).unwrap();
        assert_eq!(gic.read_iar1(0).unwrap(), 3);
        gic.write_eoir1(0, 3).unwrap();
        assert_eq!(gic.read_iar1(0).unwrap(), INTID_SPURIOUS);

        // PMR = 0xFF unmasks PPI 27.
        gic.set_pmr(0, IDLE_PRIORITY).unwrap();
        assert_eq!(gic.read_iar1(0).unwrap(), 27);
        gic.write_eoir1(0, 27).unwrap();
    }

    #[test]
    fn spurious_1023_handling_and_group_disable() {
        let mut gic = GicV3::new(1);

        // Empty queue -> 1023.
        assert_eq!(gic.read_iar1(0).unwrap(), INTID_SPURIOUS);

        // Pending but disabled -> 1023.
        gic.set_pending(0, 42).unwrap();
        assert_eq!(gic.read_iar1(0).unwrap(), INTID_SPURIOUS);

        // Enabled, but ICC_IGRPEN1_EL1 disabled -> 1023.
        gic.enable_irq(0, 42).unwrap();
        gic.icc_mut(0).unwrap().set_group1_enabled(false);
        assert_eq!(gic.read_iar1(0).unwrap(), INTID_SPURIOUS);

        // Writing 1023 to EOIR1 is a valid no-op.
        gic.write_eoir1(0, INTID_SPURIOUS).unwrap();

        // Re-enabling ICC_IGRPEN1_EL1 delivers SPI 42.
        gic.icc_mut(0).unwrap().set_group1_enabled(true);
        assert_eq!(gic.read_iar1(0).unwrap(), 42);
        gic.write_eoir1(0, 42).unwrap();
    }

    #[test]
    fn eoir_clears_active_state_and_allows_redelivery() {
        let mut gic = GicV3::new(1);
        gic.route_spi(50, 0).unwrap();
        gic.enable_irq(0, 50).unwrap();
        gic.set_pending(0, 50).unwrap();

        // Acknowledge transitions pending -> active.
        assert_eq!(gic.read_iar1(0).unwrap(), 50);
        let st = gic.gicd.state(50).unwrap();
        assert!(!st.line.pending);
        assert!(st.line.active);

        // Re-asserting while active does not re-deliver before EOIR1.
        gic.set_pending(0, 50).unwrap();
        assert_eq!(gic.read_iar1(0).unwrap(), INTID_SPURIOUS);

        // EOIR1 clears active state; pending second edge is now delivered.
        gic.write_eoir1(0, 50).unwrap();
        assert!(!gic.gicd.state(50).unwrap().line.active);
        assert_eq!(gic.read_iar1(0).unwrap(), 50);
        gic.write_eoir1(0, 50).unwrap();

        // Second EOIR1 on an inactive IRQ returns NotActive error.
        assert_eq!(gic.write_eoir1(0, 50), Err(GicError::NotActive(50)));
    }

    #[test]
    fn nested_preemption_by_higher_priority_irq() {
        let mut gic = GicV3::new(1);

        gic.route_spi(80, 0).unwrap();
        gic.enable_irq(0, 80).unwrap();
        gic.set_priority(0, 80, 0x80).unwrap();

        gic.enable_irq(0, INTID_NON_SECURE_PHYS_TIMER).unwrap();
        gic.set_priority(0, INTID_NON_SECURE_PHYS_TIMER, 0x20).unwrap();

        gic.route_spi(81, 0).unwrap();
        gic.enable_irq(0, 81).unwrap();
        gic.set_priority(0, 81, 0x90).unwrap();

        // Start servicing SPI 80 (prio 0x80).
        gic.set_pending(0, 80).unwrap();
        assert_eq!(gic.read_iar1(0).unwrap(), 80);
        assert_eq!(gic.icc(0).unwrap().running_priority(), 0x80);

        // Lower-priority SPI 81 (0x90) cannot preempt SPI 80.
        gic.set_pending(0, 81).unwrap();
        assert_eq!(gic.read_iar1(0).unwrap(), INTID_SPURIOUS);

        // Higher-priority PPI 30 (0x20) preempts SPI 80.
        gic.set_pending(0, INTID_NON_SECURE_PHYS_TIMER).unwrap();
        assert_eq!(gic.read_iar1(0).unwrap(), INTID_NON_SECURE_PHYS_TIMER);
        assert_eq!(gic.icc(0).unwrap().running_priority(), 0x20);
        assert_eq!(gic.icc(0).unwrap().active_depth(), 2);

        // Unwind PPI 30 -> running priority returns to 0x80 -> SPI 81 still blocked.
        gic.write_eoir1(0, INTID_NON_SECURE_PHYS_TIMER).unwrap();
        assert_eq!(gic.icc(0).unwrap().running_priority(), 0x80);
        assert_eq!(gic.read_iar1(0).unwrap(), INTID_SPURIOUS);

        // Unwind SPI 80 -> idle -> SPI 81 is now delivered.
        gic.write_eoir1(0, 80).unwrap();
        assert_eq!(gic.icc(0).unwrap().running_priority(), IDLE_PRIORITY);
        assert_eq!(gic.read_iar1(0).unwrap(), 81);
        gic.write_eoir1(0, 81).unwrap();
    }

    #[test]
    fn smp_ipi_delivery_via_icc_sgi1r_el1() {
        let mut gic = GicV3::new(4);
        for cpu in 0..4 {
            gic.enable_irq(cpu, 2).unwrap();
            gic.enable_irq(cpu, 7).unwrap();
        }

        // Verify raw register round-trip encoding.
        let sgi_targeted = Sgi1r::targeted(2, (1 << 1) | (1 << 3)).unwrap();
        let raw = sgi_targeted.to_raw();
        assert_eq!(Sgi1r::from_raw(raw), sgi_targeted);

        // CPU 0 sends SGI 2 to CPUs 1 and 3.
        let count = gic.write_sgi1r(0, sgi_targeted).unwrap();
        assert_eq!(count, 2);
        assert_eq!(gic.read_iar1(0).unwrap(), INTID_SPURIOUS);
        assert_eq!(gic.read_iar1(1).unwrap(), 2);
        assert_eq!(gic.read_iar1(2).unwrap(), INTID_SPURIOUS);
        assert_eq!(gic.read_iar1(3).unwrap(), 2);
        gic.write_eoir1(1, 2).unwrap();
        gic.write_eoir1(3, 2).unwrap();

        // CPU 2 broadcasts SGI 7 to all other cores (IRM = 1 -> CPUs 0, 1, 3).
        let sgi_bcast = Sgi1r::broadcast_others(7).unwrap();
        assert_eq!(Sgi1r::from_raw(sgi_bcast.to_raw()), sgi_bcast);
        let bcast_count = gic.write_sgi1r(2, sgi_bcast).unwrap();
        assert_eq!(bcast_count, 3);
        assert_eq!(gic.read_iar1(0).unwrap(), 7);
        assert_eq!(gic.read_iar1(1).unwrap(), 7);
        assert_eq!(gic.read_iar1(2).unwrap(), INTID_SPURIOUS);
        assert_eq!(gic.read_iar1(3).unwrap(), 7);
    }

    #[test]
    fn timer_conversions_24mhz_apple_silicon() {
        let f = TimerFreqHz::APPLE_SILICON_24MHZ;
        assert_eq!(f.us_to_ticks(1), 24);
        assert_eq!(f.us_to_ticks(1_000), 24_000);
        assert_eq!(f.us_to_ticks(1_000_000), 24_000_000);
        assert_eq!(f.ticks_to_us(24), 1);
        assert_eq!(f.ticks_to_us(24_000_000), 1_000_000);
        assert_eq!(f.ticks_to_ns(24), 1_000);
        assert_eq!(f.ns_to_ticks(1_000), 24);
        assert_eq!(f.us_to_ticks(VSYNC_240HZ_PERIOD_US), 99_984);
    }

    #[test]
    fn timer_conversions_62_5mhz_qemu_virt() {
        let f = TimerFreqHz::QEMU_VIRT_62_5MHZ;
        assert_eq!(f.us_to_ticks(2), 125);
        assert_eq!(f.us_to_ticks(1_000), 62_500);
        assert_eq!(f.us_to_ticks(1_000_000), 62_500_000);
        assert_eq!(f.ticks_to_us(125), 2);
        assert_eq!(f.ticks_to_us(62_500_000), 1_000_000);
        assert_eq!(f.ticks_to_ns(125), 2_000);
        assert_eq!(f.ns_to_ticks(2_000), 125);
    }

    #[test]
    fn timer_u128_overflow_safety() {
        let f24 = TimerFreqHz::APPLE_SILICON_24MHZ;
        let f62 = TimerFreqHz::QEMU_VIRT_62_5MHZ;

        // 100 years in microseconds (~3.15e15 us) would overflow u64 * freq without u128.
        let hundred_years_us: u64 = 100 * 365 * 24 * 3_600 * 1_000_000;
        let ticks_24 = f24.us_to_ticks(hundred_years_us);
        assert_eq!(f24.ticks_to_us(ticks_24), hundred_years_us);

        let ticks_62 = f62.us_to_ticks(hundred_years_us);
        assert_eq!(f62.ticks_to_us(ticks_62), hundred_years_us);

        // Extreme u64::MAX inputs saturate cleanly without panic.
        assert_eq!(f62.us_to_ticks(u64::MAX), u64::MAX);
        assert_eq!(f24.ticks_to_ns(u64::MAX), u64::MAX);
        assert!(f62.ticks_to_us(u64::MAX) > 0);
        assert!(f24.ns_to_ticks(u64::MAX) > 0);
        assert_eq!(TimerFreqHz::new(0), None);
    }

    #[test]
    fn timer_countdown_and_deadline_fire_ppi30() {
        let mut gic = GicV3::new(1);
        gic.enable_irq(0, INTID_NON_SECURE_PHYS_TIMER).unwrap();

        let mut timer = ArchTimer::new(TimerFreqHz::APPLE_SILICON_24MHZ);
        timer.set_countdown_us(1_000); // 24,000 ticks
        assert_eq!(timer.deadline(), 24_000);
        assert_eq!(timer.poll_irq(&mut gic, 0).unwrap(), None);

        // One tick before deadline: not fired yet.
        timer.advance_ticks(23_999);
        assert_eq!(timer.poll_irq(&mut gic, 0).unwrap(), None);
        assert_eq!(gic.read_iar1(0).unwrap(), INTID_SPURIOUS);

        // At exact deadline: PPI 30 fires and is acknowledged.
        timer.advance_ticks(1);
        assert_eq!(
            timer.poll_irq(&mut gic, 0).unwrap(),
            Some(INTID_NON_SECURE_PHYS_TIMER)
        );
        assert_eq!(timer.cntp_ctl_el0(), 0b101); // ENABLE | ISTATUS
        assert_eq!(gic.read_iar1(0).unwrap(), INTID_NON_SECURE_PHYS_TIMER);
        gic.write_eoir1(0, INTID_NON_SECURE_PHYS_TIMER).unwrap();

        // Program an absolute deadline further ahead; condition clears until reached.
        timer.set_deadline_ticks(50_000);
        assert_eq!(timer.poll_irq(&mut gic, 0).unwrap(), None);
        timer.set_counter(50_000);
        assert_eq!(
            timer.poll_irq(&mut gic, 0).unwrap(),
            Some(INTID_NON_SECURE_PHYS_TIMER)
        );
    }

    #[test]
    fn timer_imask_and_disable_suppress_ppi30() {
        let mut gic = GicV3::new(1);
        gic.enable_irq(0, INTID_NON_SECURE_PHYS_TIMER).unwrap();

        let mut timer = ArchTimer::new(TimerFreqHz::QEMU_VIRT_62_5MHZ);
        timer.set_deadline_ticks(1_000);
        timer.set_masked(true);
        timer.advance_ticks(2_000);

        // Condition met (ISTATUS=1), but IMASK=1 suppresses IRQ assertion.
        assert!(timer.is_condition_met());
        assert_eq!(timer.cntp_ctl_el0(), 0b111); // ENABLE | IMASK | ISTATUS
        assert_eq!(timer.poll_irq(&mut gic, 0).unwrap(), None);

        // Unmasking asserts PPI 30 immediately.
        timer.set_masked(false);
        assert_eq!(
            timer.poll_irq(&mut gic, 0).unwrap(),
            Some(INTID_NON_SECURE_PHYS_TIMER)
        );

        // Disabling clears both condition and IRQ assertion.
        timer.disable();
        assert!(!timer.is_condition_met());
        assert_eq!(timer.cntp_ctl_el0(), 0);
        assert_eq!(timer.poll_irq(&mut gic, 0).unwrap(), None);
    }

    #[test]
    fn vsync_240hz_tick_pacing_zero_drift() {
        // Test both 24 MHz (exact integer 100,000 ticks/frame) and 62.5 MHz (fractional 260,416.666...).
        for freq in [
            TimerFreqHz::APPLE_SILICON_24MHZ,
            TimerFreqHz::QEMU_VIRT_62_5MHZ,
        ] {
            let mut gic = GicV3::new(1);
            gic.enable_irq(0, INTID_NON_SECURE_PHYS_TIMER).unwrap();

            let mut timer = ArchTimer::new(freq);
            let mut pacer = VsyncPacer240Hz::new(freq, 0);
            assert_eq!(pacer.nominal_period_us(), 4_166);

            let mut last_deadline = 0u64;
            for _ in 0..VSYNC_240HZ_RATE_HZ {
                let deadline = pacer.arm_next(&mut timer);
                assert!(deadline > last_deadline);
                timer.set_counter(deadline);
                assert_eq!(
                    timer.poll_irq(&mut gic, 0).unwrap(),
                    Some(INTID_NON_SECURE_PHYS_TIMER)
                );
                assert_eq!(gic.read_iar1(0).unwrap(), INTID_NON_SECURE_PHYS_TIMER);
                gic.write_eoir1(0, INTID_NON_SECURE_PHYS_TIMER).unwrap();
                last_deadline = deadline;
            }

            // Over 240 frames, total ticks MUST equal exactly 1.000000 second (CNTFRQ_EL0).
            assert_eq!(pacer.frames_scheduled(), 240);
            assert_eq!(last_deadline, freq.hz());
        }

        // Also verify nominal 4,166 us helper on ArchTimer.
        let mut timer = ArchTimer::new(TimerFreqHz::APPLE_SILICON_24MHZ);
        timer.schedule_vsync_240hz_us();
        assert_eq!(timer.deadline(), 99_984);
    }
}
