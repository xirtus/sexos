// SPDX-License-Identifier: GPL-3.0-only
#![forbid(unsafe_code)]
//! Zero-Reboot In-RAM Kernel Handoff, SMP Rendezvous & Physical Relocator Planner.
//!
//! Plans and enforces deterministic, zero-reboot in-RAM kernel replacement on
//! SexOS (`SXKC` handoff capsule + physical trampoline):
//!
//! 1. **Collision-Free Physical Relocation Planner (`KernelHandoffPlanner`)**:
//!    Given all protected physical memory ranges (live user page directories,
//!    DMA buffers, active framebuffer, `SXKC` capsule, trampoline code) and the
//!    replacement kernel's ELF64 `PT_LOAD` segments, verifies zero overlap with
//!    protected memory BEFORE quiescing or parking any CPU, orders scratch-to-
//!    final `RelocationMove` steps to avoid clobbering unread scratch pages, and
//!    uses an optional collision-free bounce pool to break mutual overlap cycles.
//! 2. **SMP Core Rendezvous (`SmpRendezvous`)**:
//!    Tracks an online CPU bitmask (`1..=64` cores), dispatches an NMI/IPI park
//!    signal to all secondary cores, enforces `parked_mask == online_mask & !(1 << bsp_core)`
//!    within `max_park_us` (default `5_000 us`), or cleanly aborts and unparks
//!    every parked core without downtime.
//! 3. **`< 50 ms` Total Handoff Budget Enforcer (`HandoffStateMachine`)**:
//!    Drives the strict phase progression
//!    `Idle -> ValidatingElf -> StagingPages -> ParkingSmp -> ExportingSxkc -> JumpingTrampoline -> Hydrated | Aborted`
//!    with exact microsecond per-stage telemetry and hard `< 50_000 us` deadline
//!    enforcement.
//!
//! Pure `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, zero external crate
//! dependencies, and pure integer arithmetic (`+soft-float` safe).

#[cfg(test)]
extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

/// Physical page size used for collision-free relocation alignment (4 KiB).
pub const PAGE_SIZE: u64 = 4096;

/// Default maximum time permitted for all secondary SMP cores to park (5 ms).
pub const DEFAULT_MAX_PARK_US: u64 = 5_000;

/// Default strict upper bound on total kernel handoff duration (`< 50 ms`).
pub const DEFAULT_HANDOFF_BUDGET_US: u64 = 50_000;

/// Maximum number of SMP CPU cores representable in the 64-bit online mask.
pub const MAX_SMP_CORES: u8 = 64;

/// Magic header for SexOS Kernel Handoff Capsules (`SXKC`).
pub const SXKC_MAGIC: [u8; 4] = *b"SXKC";

/// ELF64 segment permission flag: executable (`PF_X`).
pub const PF_X: u32 = 1 << 0;
/// ELF64 segment permission flag: writable (`PF_W`).
pub const PF_W: u32 = 1 << 1;
/// ELF64 segment permission flag: readable (`PF_R`).
pub const PF_R: u32 = 1 << 2;

/// Align `addr` down to the nearest `PAGE_SIZE` boundary.
#[inline]
pub const fn page_align_down(addr: u64) -> u64 {
    addr & !(PAGE_SIZE - 1)
}

/// Align `addr` up to the nearest `PAGE_SIZE` boundary, returning `None` on overflow.
#[inline]
pub const fn page_align_up(addr: u64) -> Option<u64> {
    match addr.checked_add(PAGE_SIZE - 1) {
        Some(sum) => Some(sum & !(PAGE_SIZE - 1)),
        None => None,
    }
}

/// Returns `true` if half-open intervals `[a_start, a_end)` and `[b_start, b_end)` intersect.
#[inline]
pub const fn ranges_overlap(a_start: u64, a_end: u64, b_start: u64, b_end: u64) -> bool {
    a_start < b_end && b_start < a_end
}

/// Classification of a protected physical memory range that the new kernel image
/// must NEVER overwrite during in-RAM handoff.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProtectedRegionKind {
    /// Live userspace page directory / page-table hierarchy.
    UserPageDirectory,
    /// Active hardware DMA ring or scatter-gather buffer.
    DmaBuffer,
    /// Live display framebuffer scanned out by hardware.
    ActiveFramebuffer,
    /// Serialized `SXKC` kernel handoff capsule.
    SxkcCapsule,
    /// Identity-mapped physical trampoline code page.
    TrampolineCode,
    /// Other firmware/hardware-reserved physical range.
    ReservedHardware,
}

impl fmt::Display for ProtectedRegionKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UserPageDirectory => f.write_str("UserPageDirectory"),
            Self::DmaBuffer => f.write_str("DmaBuffer"),
            Self::ActiveFramebuffer => f.write_str("ActiveFramebuffer"),
            Self::SxkcCapsule => f.write_str("SxkcCapsule"),
            Self::TrampolineCode => f.write_str("TrampolineCode"),
            Self::ReservedHardware => f.write_str("ReservedHardware"),
        }
    }
}

/// A non-empty physical memory range `[start, start + len)` protected from
/// relocation overwrites.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PhysRegion {
    /// Inclusive physical start address.
    pub start: u64,
    /// Length in bytes (strictly positive).
    pub len: u64,
    /// Semantic class of this protected region.
    pub kind: ProtectedRegionKind,
    /// Human-readable identifier (e.g. `"user-pd-pid1"`, `"nvme-dma0"`, `"fb0"`).
    pub label: String,
}

impl PhysRegion {
    /// Constructs a validated non-empty protected physical region.
    pub fn new(
        start: u64,
        len: u64,
        kind: ProtectedRegionKind,
        label: impl Into<String>,
    ) -> Result<Self, HandoffError> {
        if len == 0 {
            return Err(HandoffError::EmptyPhysicalRegion);
        }
        if start.checked_add(len).is_none() {
            return Err(HandoffError::AddressOverflow { start, len });
        }
        Ok(Self {
            start,
            len,
            kind,
            label: label.into(),
        })
    }

    /// Exclusive physical end address (`start + len`).
    #[inline]
    pub const fn end(&self) -> u64 {
        self.start + self.len
    }

    /// Page-rounded inclusive/exclusive bounds `[aligned_start, aligned_end)`.
    pub fn page_bounds(&self) -> Result<(u64, u64), HandoffError> {
        let aligned_start = page_align_down(self.start);
        let aligned_end =
            page_align_up(self.end()).ok_or(HandoffError::AddressOverflow {
                start: self.start,
                len: self.len,
            })?;
        Ok((aligned_start, aligned_end))
    }

    /// Returns `true` if this region overlaps `[other_start, other_end)`.
    #[inline]
    pub const fn overlaps_range(&self, other_start: u64, other_end: u64) -> bool {
        ranges_overlap(self.start, self.end(), other_start, other_end)
    }

    /// Returns `true` if this region's 4 KiB page footprint overlaps `[other_start, other_end)`.
    pub fn overlaps_pages(&self, other_start: u64, other_end: u64) -> Result<bool, HandoffError> {
        let (p_start, p_end) = self.page_bounds()?;
        let o_start = page_align_down(other_start);
        let o_end = page_align_up(other_end).ok_or(HandoffError::AddressOverflow {
            start: other_start,
            len: other_end.saturating_sub(other_start),
        })?;
        Ok(ranges_overlap(p_start, p_end, o_start, o_end))
    }
}

/// Descriptor for a replacement kernel ELF64 `PT_LOAD` segment staged in scratch RAM.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ElfLoadSegment {
    /// Zero-based `PT_LOAD` segment index in the ELF64 program header table.
    pub segment_index: usize,
    /// Physical address in scratch RAM where initialized bytes are staged.
    pub scratch_phys: u64,
    /// Final target physical address where the kernel expects this segment.
    pub dest_phys: u64,
    /// Number of initialized bytes (`p_filesz`) to copy from `scratch_phys`.
    pub file_size: u64,
    /// Total in-memory footprint (`p_memsz`); trailing `mem_size - file_size` is zero-filled.
    pub mem_size: u64,
    /// ELF64 segment permission flags (`PF_R | PF_W | PF_X`).
    pub flags: u32,
}

impl ElfLoadSegment {
    /// Validates segment invariants and checks for physical address overflow.
    pub fn validate(&self) -> Result<(), HandoffError> {
        if self.mem_size == 0 {
            return Err(HandoffError::InvalidElfSegment {
                segment_index: self.segment_index,
                reason: "mem_size must be non-zero",
            });
        }
        if self.file_size > self.mem_size {
            return Err(HandoffError::InvalidElfSegment {
                segment_index: self.segment_index,
                reason: "file_size exceeds mem_size",
            });
        }
        let scratch_end =
            self.scratch_phys
                .checked_add(self.file_size)
                .ok_or(HandoffError::AddressOverflow {
                    start: self.scratch_phys,
                    len: self.file_size,
                })?;
        let dest_end =
            self.dest_phys
                .checked_add(self.mem_size)
                .ok_or(HandoffError::AddressOverflow {
                    start: self.dest_phys,
                    len: self.mem_size,
                })?;
        if page_align_up(scratch_end).is_none() {
            return Err(HandoffError::AddressOverflow {
                start: self.scratch_phys,
                len: self.file_size,
            });
        }
        if page_align_up(dest_end).is_none() {
            return Err(HandoffError::AddressOverflow {
                start: self.dest_phys,
                len: self.mem_size,
            });
        }
        Ok(())
    }

    /// Exclusive scratch end address (`scratch_phys + file_size`).
    #[inline]
    pub const fn scratch_end(&self) -> u64 {
        self.scratch_phys + self.file_size
    }

    /// Exclusive final destination end address (`dest_phys + mem_size`).
    #[inline]
    pub const fn dest_end(&self) -> u64 {
        self.dest_phys + self.mem_size
    }
}

/// A single atomic copy + optional `.bss` zero-fill step executed by the physical
/// handoff trampoline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RelocationMove {
    /// Originating ELF64 `PT_LOAD` segment index.
    pub segment_index: usize,
    /// Source physical address.
    pub src_phys: u64,
    /// Destination physical address.
    pub dest_phys: u64,
    /// Bytes to copy from `src_phys` to `dest_phys`.
    pub copy_len: u64,
    /// Start physical address of trailing `.bss` zero-fill (`dest_phys + copy_len`).
    pub zero_fill_start: u64,
    /// Number of trailing bytes to zero-fill (`0` for intermediate bounce moves).
    pub zero_fill_len: u64,
    /// `true` if this step relocates bytes into an intermediate bounce buffer to
    /// break a scratch-vs-destination overlap cycle.
    pub is_bounce: bool,
}

/// Verified, collision-free physical relocation plan ready for the trampoline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RelocationPlan {
    /// Ordered relocation steps guaranteed never to overwrite protected regions
    /// or unread source pages.
    pub moves: Vec<RelocationMove>,
    /// Total bytes copied across all moves.
    pub total_copy_bytes: u64,
    /// Total `.bss` bytes zero-filled across all moves.
    pub total_zero_bytes: u64,
    /// Physical entry point of the replacement kernel.
    pub entry_point_phys: u64,
    /// Physical address of the identity-mapped trampoline stub.
    pub trampoline_phys: u64,
    /// Physical address of the exported `SXKC` handoff capsule.
    pub sxkc_phys: u64,
}

/// Errors produced during physical relocation planning, SMP rendezvous, or
/// handoff state-machine execution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HandoffError {
    /// A physical region had zero length.
    EmptyPhysicalRegion,
    /// A physical address computation overflowed `u64`.
    AddressOverflow { start: u64, len: u64 },
    /// No `PT_LOAD` segments were provided to the planner.
    NoLoadSegments,
    /// An ELF64 `PT_LOAD` segment failed structural validation.
    InvalidElfSegment {
        segment_index: usize,
        reason: &'static str,
    },
    /// A `PT_LOAD` segment destination overlaps a protected physical memory range.
    ProtectedRegionOverlap {
        segment_index: usize,
        dest_start: u64,
        dest_end: u64,
        protected_kind: ProtectedRegionKind,
        protected_label: String,
        protected_start: u64,
        protected_end: u64,
    },
    /// Two `PT_LOAD` segments claim overlapping final physical destination ranges.
    SegmentDestinationOverlap {
        first_segment: usize,
        second_segment: usize,
    },
    /// Scratch-to-destination dependencies formed a cycle and no sufficient
    /// collision-free bounce pool was available to break it.
    RelocationCycle { remaining_segments: Vec<usize> },
    /// The configured bounce pool overlaps a protected region or is exhausted.
    BouncePoolUnavailable { needed_bytes: u64 },
    /// Invalid SMP online mask, BSP core index, or park timeout.
    InvalidSmpConfig { reason: &'static str },
    /// Invalid core ID or core not expected to park.
    InvalidSmpCore { core_id: u8 },
    /// SMP rendezvous operation called in an invalid rendezvous state.
    InvalidRendezvousState {
        expected: RendezvousState,
        actual: RendezvousState,
    },
    /// One or more secondary cores failed to park within `max_park_us`; all
    /// parked cores were cleanly unparked.
    SmpParkTimeout {
        missing_mask: u64,
        unparked_mask: u64,
        elapsed_us: u64,
        max_park_us: u64,
    },
    /// Attempted to export `SXKC` or jump while secondary cores were not all parked.
    SmpNotParked { missing_mask: u64 },
    /// Total handoff duration met or exceeded the strict `< 50 ms` deadline.
    BudgetExceeded {
        elapsed_us: u64,
        budget_us: u64,
        phase: HandoffPhase,
    },
    /// Attempted an illegal or out-of-order phase transition.
    InvalidPhaseTransition {
        from: HandoffPhase,
        to: HandoffPhase,
    },
    /// Provided timestamp went backwards relative to the previous event.
    NonMonotonicClock {
        previous_us: u64,
        current_us: u64,
    },
}

impl fmt::Display for HandoffError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyPhysicalRegion => f.write_str("physical region length must be non-zero"),
            Self::AddressOverflow { start, len } => {
                write!(f, "physical address overflow: start={start:#x}, len={len:#x}")
            }
            Self::NoLoadSegments => f.write_str("no ELF64 PT_LOAD segments supplied"),
            Self::InvalidElfSegment {
                segment_index,
                reason,
            } => write!(f, "invalid ELF64 PT_LOAD segment {segment_index}: {reason}"),
            Self::ProtectedRegionOverlap {
                segment_index,
                dest_start,
                dest_end,
                protected_kind,
                protected_label,
                protected_start,
                protected_end,
            } => write!(
                f,
                "PT_LOAD segment {segment_index} [{dest_start:#x}..{dest_end:#x}) overlaps protected {protected_kind} ({protected_label}) [{protected_start:#x}..{protected_end:#x})"
            ),
            Self::SegmentDestinationOverlap {
                first_segment,
                second_segment,
            } => write!(
                f,
                "PT_LOAD segments {first_segment} and {second_segment} have overlapping destinations"
            ),
            Self::RelocationCycle { remaining_segments } => write!(
                f,
                "relocation dependency cycle across segments {remaining_segments:?} with no bounce pool"
            ),
            Self::BouncePoolUnavailable { needed_bytes } => {
                write!(f, "collision-free bounce pool unavailable for {needed_bytes} bytes")
            }
            Self::InvalidSmpConfig { reason } => write!(f, "invalid SMP config: {reason}"),
            Self::InvalidSmpCore { core_id } => write!(f, "invalid SMP core id {core_id}"),
            Self::InvalidRendezvousState { expected, actual } => write!(
                f,
                "invalid SMP rendezvous state: expected {expected:?}, got {actual:?}"
            ),
            Self::SmpParkTimeout {
                missing_mask,
                unparked_mask,
                elapsed_us,
                max_park_us,
            } => write!(
                f,
                "SMP park timeout after {elapsed_us} us (limit {max_park_us} us): missing={missing_mask:#x}, unparked={unparked_mask:#x}"
            ),
            Self::SmpNotParked { missing_mask } => {
                write!(f, "secondary SMP cores not all parked: missing={missing_mask:#x}")
            }
            Self::BudgetExceeded {
                elapsed_us,
                budget_us,
                phase,
            } => write!(
                f,
                "handoff budget exceeded in phase {phase:?}: {elapsed_us} us >= {budget_us} us"
            ),
            Self::InvalidPhaseTransition { from, to } => {
                write!(f, "invalid handoff phase transition: {from:?} -> {to:?}")
            }
            Self::NonMonotonicClock {
                previous_us,
                current_us,
            } => write!(
                f,
                "non-monotonic handoff clock: {current_us} us < previous {previous_us} us"
            ),
        }
    }
}

/// Collision-free physical relocation planner for zero-reboot kernel handoff.
#[derive(Clone, Debug)]
pub struct KernelHandoffPlanner {
    protected_regions: Vec<PhysRegion>,
    load_segments: Vec<ElfLoadSegment>,
    bounce_pool: Option<(u64, u64)>,
    entry_point_phys: u64,
    trampoline_phys: u64,
    sxkc_phys: u64,
}

impl KernelHandoffPlanner {
    /// Creates a new planner targeting the given entry point, trampoline, and `SXKC` addresses.
    pub fn new(entry_point_phys: u64, trampoline_phys: u64, sxkc_phys: u64) -> Self {
        Self {
            protected_regions: Vec::new(),
            load_segments: Vec::new(),
            bounce_pool: None,
            entry_point_phys,
            trampoline_phys,
            sxkc_phys,
        }
    }

    /// Registers a protected physical range that must never be clobbered.
    pub fn add_protected_region(&mut self, region: PhysRegion) {
        self.protected_regions.push(region);
    }

    /// Registers an ELF64 `PT_LOAD` segment to be relocated by the trampoline.
    pub fn add_load_segment(&mut self, segment: ElfLoadSegment) {
        self.load_segments.push(segment);
    }

    /// Configures an optional scratch bounce pool `[start, start + len)` used to
    /// break mutual scratch-vs-destination overlap cycles.
    pub fn set_bounce_pool(&mut self, start: u64, len: u64) -> Result<(), HandoffError> {
        if len == 0 {
            return Err(HandoffError::EmptyPhysicalRegion);
        }
        if start.checked_add(len).is_none() {
            return Err(HandoffError::AddressOverflow { start, len });
        }
        self.bounce_pool = Some((start, len));
        Ok(())
    }

    /// Returns the registered protected regions.
    pub fn protected_regions(&self) -> &[PhysRegion] {
        &self.protected_regions
    }

    /// Returns the registered ELF64 `PT_LOAD` segments.
    pub fn load_segments(&self) -> &[ElfLoadSegment] {
        &self.load_segments
    }

    /// Computes a verified, collision-free [`RelocationPlan`].
    ///
    /// Refuses ANY overlap between a `PT_LOAD` destination (at 4 KiB page
    /// granularity) and any protected physical region (live user PDs, DMA
    /// buffers, active framebuffer, `SXKC` capsule, trampoline, hardware).
    pub fn plan(&self) -> Result<RelocationPlan, HandoffError> {
        if self.load_segments.is_empty() {
            return Err(HandoffError::NoLoadSegments);
        }

        // 1. Validate every segment structurally.
        for seg in &self.load_segments {
            seg.validate()?;
        }

        // 2. Refuse any overlap between any two segment destinations.
        for i in 0..self.load_segments.len() {
            let a = &self.load_segments[i];
            let a_start = page_align_down(a.dest_phys);
            let a_end = page_align_up(a.dest_end()).ok_or(HandoffError::AddressOverflow {
                start: a.dest_phys,
                len: a.mem_size,
            })?;
            for b in &self.load_segments[(i + 1)..] {
                let b_start = page_align_down(b.dest_phys);
                let b_end = page_align_up(b.dest_end()).ok_or(HandoffError::AddressOverflow {
                    start: b.dest_phys,
                    len: b.mem_size,
                })?;
                if ranges_overlap(a_start, a_end, b_start, b_end) {
                    return Err(HandoffError::SegmentDestinationOverlap {
                        first_segment: a.segment_index,
                        second_segment: b.segment_index,
                    });
                }
            }
        }

        // 3. Refuse any overlap between any segment destination and any protected region.
        for seg in &self.load_segments {
            for prot in &self.protected_regions {
                if prot.overlaps_pages(seg.dest_phys, seg.dest_end())? {
                    return Err(HandoffError::ProtectedRegionOverlap {
                        segment_index: seg.segment_index,
                        dest_start: seg.dest_phys,
                        dest_end: seg.dest_end(),
                        protected_kind: prot.kind,
                        protected_label: prot.label.clone(),
                        protected_start: prot.start,
                        protected_end: prot.end(),
                    });
                }
            }
        }

        // 4. Order relocation moves so no segment's destination overwrites another
        //    unmoved segment's scratch bytes. If a cycle exists, break it via the
        //    bounce pool if available and collision-free.
        let n = self.load_segments.len();
        let mut active_src: Vec<u64> = self.load_segments.iter().map(|s| s.scratch_phys).collect();
        let mut moved: Vec<bool> = alloc::vec![false; n];
        let mut moves: Vec<RelocationMove> = Vec::with_capacity(n);
        let mut bounce_cursor = self.bounce_pool.map(|(start, _)| start);
        let bounce_end = self.bounce_pool.map(|(start, len)| start + len);

        let mut remaining = n;
        while remaining > 0 {
            let mut ready_idx: Option<usize> = None;

            for i in 0..n {
                if moved[i] {
                    continue;
                }
                let dest_start = self.load_segments[i].dest_phys;
                let dest_end = self.load_segments[i].dest_end();

                // Can move segment `i` now if its destination does not overlap any
                // *other* unmoved segment's current source range.
                let mut blocked = false;
                for j in 0..n {
                    if i == j || moved[j] {
                        continue;
                    }
                    let src_len = self.load_segments[j].file_size;
                    if src_len == 0 {
                        continue;
                    }
                    let src_start = active_src[j];
                    let src_end = src_start + src_len;
                    if ranges_overlap(dest_start, dest_end, src_start, src_end) {
                        blocked = true;
                        break;
                    }
                }

                if !blocked {
                    ready_idx = Some(i);
                    break;
                }
            }

            if let Some(i) = ready_idx {
                let seg = &self.load_segments[i];
                let zero_len = seg.mem_size - seg.file_size;
                moves.push(RelocationMove {
                    segment_index: seg.segment_index,
                    src_phys: active_src[i],
                    dest_phys: seg.dest_phys,
                    copy_len: seg.file_size,
                    zero_fill_start: seg.dest_phys + seg.file_size,
                    zero_fill_len: zero_len,
                    is_bounce: false,
                });
                moved[i] = true;
                remaining -= 1;
            } else {
                // Dependency cycle detected among unmoved segments. Attempt to bounce
                // the first unmoved segment with non-zero file_size into `bounce_pool`.
                let victim = (0..n)
                    .find(|&idx| !moved[idx] && self.load_segments[idx].file_size > 0);
                let Some(v_idx) = victim else {
                    let rem_ids: Vec<usize> = (0..n)
                        .filter(|&idx| !moved[idx])
                        .map(|idx| self.load_segments[idx].segment_index)
                        .collect();
                    return Err(HandoffError::RelocationCycle {
                        remaining_segments: rem_ids,
                    });
                };

                let needed = self.load_segments[v_idx].file_size;
                let Some(cursor) = bounce_cursor else {
                    let rem_ids: Vec<usize> = (0..n)
                        .filter(|&idx| !moved[idx])
                        .map(|idx| self.load_segments[idx].segment_index)
                        .collect();
                    return Err(HandoffError::RelocationCycle {
                        remaining_segments: rem_ids,
                    });
                };
                let pool_end = bounce_end.unwrap_or(cursor);
                let aligned_needed =
                    page_align_up(needed).ok_or(HandoffError::BouncePoolUnavailable {
                        needed_bytes: needed,
                    })?;
                let slot_end = cursor.checked_add(aligned_needed).ok_or(
                    HandoffError::BouncePoolUnavailable {
                        needed_bytes: needed,
                    },
                )?;
                if slot_end > pool_end {
                    return Err(HandoffError::BouncePoolUnavailable {
                        needed_bytes: needed,
                    });
                }

                // Verify the bounce slot itself never overlaps any protected region,
                // any segment destination, or any active source.
                for prot in &self.protected_regions {
                    if prot.overlaps_pages(cursor, slot_end)? {
                        return Err(HandoffError::BouncePoolUnavailable {
                            needed_bytes: needed,
                        });
                    }
                }
                for k in 0..n {
                    let seg_k = &self.load_segments[k];
                    if ranges_overlap(cursor, slot_end, seg_k.dest_phys, seg_k.dest_end()) {
                        return Err(HandoffError::BouncePoolUnavailable {
                            needed_bytes: needed,
                        });
                    }
                    if !moved[k] && seg_k.file_size > 0 {
                        let s_start = active_src[k];
                        let s_end = s_start + seg_k.file_size;
                        if ranges_overlap(cursor, slot_end, s_start, s_end) {
                            return Err(HandoffError::BouncePoolUnavailable {
                                needed_bytes: needed,
                            });
                        }
                    }
                }

                moves.push(RelocationMove {
                    segment_index: self.load_segments[v_idx].segment_index,
                    src_phys: active_src[v_idx],
                    dest_phys: cursor,
                    copy_len: needed,
                    zero_fill_start: cursor + needed,
                    zero_fill_len: 0,
                    is_bounce: true,
                });
                active_src[v_idx] = cursor;
                bounce_cursor = Some(slot_end);
            }
        }

        let mut total_copy_bytes = 0u64;
        let mut total_zero_bytes = 0u64;
        for mv in &moves {
            total_copy_bytes = total_copy_bytes.saturating_add(mv.copy_len);
            total_zero_bytes = total_zero_bytes.saturating_add(mv.zero_fill_len);
        }

        Ok(RelocationPlan {
            moves,
            total_copy_bytes,
            total_zero_bytes,
            entry_point_phys: self.entry_point_phys,
            trampoline_phys: self.trampoline_phys,
            sxkc_phys: self.sxkc_phys,
        })
    }
}

/// Lifecycle state of an [`SmpRendezvous`] barrier.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RendezvousState {
    /// No park NMI/IPI has been dispatched yet.
    Idle,
    /// Park NMI/IPI dispatched; waiting for all secondary cores to acknowledge.
    Parking,
    /// All secondary cores are parked in their quiescent trampoline loop.
    AllParked,
    /// Rendezvous timed out or was aborted; all previously parked cores were unparked.
    AbortedUnparked,
}

/// SMP multi-core NMI/IPI park rendezvous tracker for `1..=64` cores.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SmpRendezvous {
    online_mask: u64,
    bsp_core: u8,
    max_park_us: u64,
    parked_mask: u64,
    last_unparked_mask: u64,
    signal_dispatched: bool,
    unpark_dispatched: bool,
    dispatch_timestamp_us: u64,
    last_timestamp_us: u64,
    state: RendezvousState,
}

impl SmpRendezvous {
    /// Creates a new SMP rendezvous tracker from an explicit `online_mask` (`1..=64` bits),
    /// bootstrap processor ID `bsp_core`, and maximum park deadline `max_park_us`.
    pub fn new(online_mask: u64, bsp_core: u8, max_park_us: u64) -> Result<Self, HandoffError> {
        if online_mask == 0 {
            return Err(HandoffError::InvalidSmpConfig {
                reason: "online_mask must have at least 1 online core",
            });
        }
        if bsp_core >= MAX_SMP_CORES {
            return Err(HandoffError::InvalidSmpConfig {
                reason: "bsp_core must be in 0..64",
            });
        }
        if (online_mask & (1u64 << bsp_core)) == 0 {
            return Err(HandoffError::InvalidSmpConfig {
                reason: "bsp_core must be present in online_mask",
            });
        }
        if max_park_us == 0 {
            return Err(HandoffError::InvalidSmpConfig {
                reason: "max_park_us must be non-zero",
            });
        }

        Ok(Self {
            online_mask,
            bsp_core,
            max_park_us,
            parked_mask: 0,
            last_unparked_mask: 0,
            signal_dispatched: false,
            unpark_dispatched: false,
            dispatch_timestamp_us: 0,
            last_timestamp_us: 0,
            state: RendezvousState::Idle,
        })
    }

    /// Convenience constructor for `core_count` (`1..=64`) contiguous cores using
    /// [`DEFAULT_MAX_PARK_US`] (`5_000 us`).
    pub fn with_core_count(core_count: u8, bsp_core: u8) -> Result<Self, HandoffError> {
        if core_count == 0 || core_count > MAX_SMP_CORES {
            return Err(HandoffError::InvalidSmpConfig {
                reason: "core_count must be in 1..=64",
            });
        }
        let online_mask = if core_count == MAX_SMP_CORES {
            u64::MAX
        } else {
            (1u64 << core_count) - 1
        };
        Self::new(online_mask, bsp_core, DEFAULT_MAX_PARK_US)
    }

    /// Bitmask of all online cores.
    #[inline]
    pub const fn online_mask(&self) -> u64 {
        self.online_mask
    }

    /// Bootstrap processor (BSP) core ID executing the handoff.
    #[inline]
    pub const fn bsp_core(&self) -> u8 {
        self.bsp_core
    }

    /// Maximum permitted park duration in microseconds.
    #[inline]
    pub const fn max_park_us(&self) -> u64 {
        self.max_park_us
    }

    /// Bitmask of secondary cores currently parked.
    #[inline]
    pub const fn parked_mask(&self) -> u64 {
        self.parked_mask
    }

    /// Bitmask of all secondary cores required to park (`online_mask & !(1 << bsp_core)`).
    #[inline]
    pub const fn expected_parked_mask(&self) -> u64 {
        self.online_mask & !(1u64 << self.bsp_core)
    }

    /// Bitmask of secondary cores that have NOT yet parked.
    #[inline]
    pub const fn missing_cores_mask(&self) -> u64 {
        self.expected_parked_mask() & !self.parked_mask
    }

    /// Returns `true` if every secondary core is parked (`parked_mask == expected_parked_mask()`).
    #[inline]
    pub const fn all_secondaries_parked(&self) -> bool {
        self.parked_mask == self.expected_parked_mask()
            && matches!(self.state, RendezvousState::AllParked)
    }

    /// Current rendezvous state.
    #[inline]
    pub const fn state(&self) -> RendezvousState {
        self.state
    }

    /// Returns `true` if the NMI/IPI park signal was dispatched.
    #[inline]
    pub const fn signal_dispatched(&self) -> bool {
        self.signal_dispatched
    }

    /// Returns `true` if an abort unpark IPI was dispatched.
    #[inline]
    pub const fn unpark_dispatched(&self) -> bool {
        self.unpark_dispatched
    }

    /// Bitmask of cores that were unparked during clean abort.
    #[inline]
    pub const fn last_unparked_mask(&self) -> u64 {
        self.last_unparked_mask
    }

    /// Elapsed microseconds since the park NMI/IPI was dispatched.
    #[inline]
    pub const fn elapsed_us(&self) -> u64 {
        self.last_timestamp_us
            .saturating_sub(self.dispatch_timestamp_us)
    }

    /// Dispatches the NMI/IPI park signal to all secondary cores and returns the
    /// target core bitmask (`expected_parked_mask()`).
    pub fn dispatch_park_ipi(&mut self, now_us: u64) -> Result<u64, HandoffError> {
        if self.state != RendezvousState::Idle {
            return Err(HandoffError::InvalidRendezvousState {
                expected: RendezvousState::Idle,
                actual: self.state,
            });
        }
        self.signal_dispatched = true;
        self.dispatch_timestamp_us = now_us;
        self.last_timestamp_us = now_us;
        let target_mask = self.expected_parked_mask();
        if target_mask == 0 {
            // Single-core system: BSP is the only online core, immediately parked.
            self.state = RendezvousState::AllParked;
        } else {
            self.state = RendezvousState::Parking;
        }
        Ok(target_mask)
    }

    /// Records a secondary core's acknowledgment that it has entered the quiescent
    /// parked loop. Returns `Ok(true)` once every secondary core is parked.
    pub fn acknowledge_core_parked(
        &mut self,
        core_id: u8,
        now_us: u64,
    ) -> Result<bool, HandoffError> {
        if self.state != RendezvousState::Parking {
            return Err(HandoffError::InvalidRendezvousState {
                expected: RendezvousState::Parking,
                actual: self.state,
            });
        }
        if now_us < self.last_timestamp_us {
            return Err(HandoffError::NonMonotonicClock {
                previous_us: self.last_timestamp_us,
                current_us: now_us,
            });
        }
        if core_id >= MAX_SMP_CORES {
            return Err(HandoffError::InvalidSmpCore { core_id });
        }
        let bit = 1u64 << core_id;
        if (self.expected_parked_mask() & bit) == 0 {
            return Err(HandoffError::InvalidSmpCore { core_id });
        }

        self.last_timestamp_us = now_us;
        let elapsed = now_us - self.dispatch_timestamp_us;
        if elapsed > self.max_park_us {
            let missing_mask = self.missing_cores_mask();
            let unparked_mask = self.abort_and_unpark();
            return Err(HandoffError::SmpParkTimeout {
                missing_mask,
                unparked_mask,
                elapsed_us: elapsed,
                max_park_us: self.max_park_us,
            });
        }

        self.parked_mask |= bit;
        if self.parked_mask == self.expected_parked_mask() {
            self.state = RendezvousState::AllParked;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// Polls rendezvous progress at `now_us`. If `elapsed > max_park_us` and any
    /// secondary core has not parked, cleanly aborts and unparks all parked cores.
    pub fn check_progress(&mut self, now_us: u64) -> Result<bool, HandoffError> {
        if self.state == RendezvousState::AllParked {
            if now_us < self.last_timestamp_us {
                return Err(HandoffError::NonMonotonicClock {
                    previous_us: self.last_timestamp_us,
                    current_us: now_us,
                });
            }
            self.last_timestamp_us = now_us;
            return Ok(true);
        }
        if self.state != RendezvousState::Parking {
            return Err(HandoffError::InvalidRendezvousState {
                expected: RendezvousState::Parking,
                actual: self.state,
            });
        }
        if now_us < self.last_timestamp_us {
            return Err(HandoffError::NonMonotonicClock {
                previous_us: self.last_timestamp_us,
                current_us: now_us,
            });
        }

        self.last_timestamp_us = now_us;
        if self.parked_mask == self.expected_parked_mask() {
            self.state = RendezvousState::AllParked;
            return Ok(true);
        }

        let elapsed = now_us - self.dispatch_timestamp_us;
        if elapsed > self.max_park_us {
            let missing_mask = self.missing_cores_mask();
            let unparked_mask = self.abort_and_unpark();
            return Err(HandoffError::SmpParkTimeout {
                missing_mask,
                unparked_mask,
                elapsed_us: elapsed,
                max_park_us: self.max_park_us,
            });
        }

        Ok(false)
    }

    /// Cleanly aborts the rendezvous and unparks every currently parked secondary
    /// core without downtime. Returns the bitmask of cores unparked.
    pub fn abort_and_unpark(&mut self) -> u64 {
        let to_unpark = self.parked_mask;
        self.last_unparked_mask = to_unpark;
        self.parked_mask = 0;
        self.unpark_dispatched = true;
        self.state = RendezvousState::AbortedUnparked;
        to_unpark
    }
}

/// Ordered phases of a zero-reboot in-RAM kernel handoff transaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandoffPhase {
    /// No handoff in progress.
    Idle,
    /// Validating replacement ELF64 image and verifying zero overlap with protected memory.
    ValidatingElf,
    /// Staging relocation descriptors and preparing trampoline scratch tables.
    StagingPages,
    /// Dispatching NMI/IPI park signals and waiting for SMP rendezvous.
    ParkingSmp,
    /// Exporting live kernel state into the `SXKC` physical capsule.
    ExportingSxkc,
    /// Executing the physical relocator trampoline and jumping to the new kernel entry.
    JumpingTrampoline,
    /// Replacement kernel has hydrated `SXKC` and resumed normal execution.
    Hydrated,
    /// Handoff cleanly aborted prior to commit; all SMP cores unparked with zero downtime.
    Aborted,
}

impl HandoffPhase {
    /// Returns `true` if `self -> next` is a valid non-abort forward transition.
    #[inline]
    pub const fn can_advance_to(self, next: Self) -> bool {
        matches!(
            (self, next),
            (Self::Idle, Self::ValidatingElf)
                | (Self::ValidatingElf, Self::StagingPages)
                | (Self::StagingPages, Self::ParkingSmp)
                | (Self::ParkingSmp, Self::ExportingSxkc)
                | (Self::ExportingSxkc, Self::JumpingTrampoline)
                | (Self::JumpingTrampoline, Self::Hydrated)
        )
    }

    /// Returns `true` if the phase is terminal (`Hydrated` or `Aborted`).
    #[inline]
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Hydrated | Self::Aborted)
    }
}

/// Exact microsecond telemetry recorded for a single completed handoff phase.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StageTelemetry {
    /// Phase that executed.
    pub phase: HandoffPhase,
    /// Monotonic microsecond timestamp when the phase began.
    pub start_us: u64,
    /// Monotonic microsecond timestamp when the phase ended.
    pub end_us: u64,
    /// Exact elapsed duration in microseconds (`end_us - start_us`).
    pub duration_us: u64,
}

/// `< 50 ms` Total Handoff Budget Enforcer & Phase State Machine.
#[derive(Clone, Debug)]
pub struct HandoffStateMachine {
    phase: HandoffPhase,
    budget_us: u64,
    handoff_start_us: Option<u64>,
    phase_start_us: u64,
    last_timestamp_us: u64,
    stage_telemetry: Vec<StageTelemetry>,
    plan: Option<RelocationPlan>,
    smp: Option<SmpRendezvous>,
    abort_reason: Option<HandoffError>,
}

impl HandoffStateMachine {
    /// Creates a new state machine with the default `< 50 ms` (`50_000 us`) budget.
    pub fn new() -> Self {
        Self::with_budget_us(DEFAULT_HANDOFF_BUDGET_US)
    }

    /// Creates a new state machine with a custom strict upper-bound budget in microseconds.
    pub fn with_budget_us(budget_us: u64) -> Self {
        Self {
            phase: HandoffPhase::Idle,
            budget_us,
            handoff_start_us: None,
            phase_start_us: 0,
            last_timestamp_us: 0,
            stage_telemetry: Vec::new(),
            plan: None,
            smp: None,
            abort_reason: None,
        }
    }

    /// Current handoff phase.
    #[inline]
    pub const fn phase(&self) -> HandoffPhase {
        self.phase
    }

    /// Strict total handoff budget upper bound in microseconds.
    #[inline]
    pub const fn budget_us(&self) -> u64 {
        self.budget_us
    }

    /// Recorded per-stage microsecond telemetry.
    pub fn stage_telemetry(&self) -> &[StageTelemetry] {
        &self.stage_telemetry
    }

    /// Verified physical relocation plan, once validated in `ValidatingElf`.
    pub fn relocation_plan(&self) -> Option<&RelocationPlan> {
        self.plan.as_ref()
    }

    /// Active or completed SMP rendezvous state, once `ParkingSmp` has begun.
    pub fn smp_rendezvous(&self) -> Option<&SmpRendezvous> {
        self.smp.as_ref()
    }

    /// Abort reason if the state machine transitioned to [`HandoffPhase::Aborted`].
    pub fn abort_reason(&self) -> Option<&HandoffError> {
        self.abort_reason.as_ref()
    }

    /// Total elapsed microseconds from `ValidatingElf` start to the latest event.
    pub fn total_elapsed_us(&self) -> u64 {
        match self.handoff_start_us {
            Some(start) => self.last_timestamp_us.saturating_sub(start),
            None => 0,
        }
    }

    /// Sum of all recorded completed stage durations in microseconds.
    pub fn sum_stage_durations_us(&self) -> u64 {
        self.stage_telemetry
            .iter()
            .fold(0u64, |acc, s| acc.saturating_add(s.duration_us))
    }

    fn check_clock(&self, now_us: u64) -> Result<(), HandoffError> {
        if self.handoff_start_us.is_some() && now_us < self.last_timestamp_us {
            return Err(HandoffError::NonMonotonicClock {
                previous_us: self.last_timestamp_us,
                current_us: now_us,
            });
        }
        Ok(())
    }

    fn check_budget(&mut self, now_us: u64) -> Result<(), HandoffError> {
        if let Some(start) = self.handoff_start_us {
            let elapsed = now_us.saturating_sub(start);
            if elapsed >= self.budget_us {
                let err = HandoffError::BudgetExceeded {
                    elapsed_us: elapsed,
                    budget_us: self.budget_us,
                    phase: self.phase,
                };
                self.enter_aborted(now_us, err.clone());
                return Err(err);
            }
        }
        Ok(())
    }

    fn record_stage_end(&mut self, now_us: u64) {
        if !matches!(self.phase, HandoffPhase::Idle | HandoffPhase::Hydrated | HandoffPhase::Aborted) {
            self.stage_telemetry.push(StageTelemetry {
                phase: self.phase,
                start_us: self.phase_start_us,
                end_us: now_us,
                duration_us: now_us.saturating_sub(self.phase_start_us),
            });
        }
    }

    fn enter_aborted(&mut self, now_us: u64, reason: HandoffError) {
        self.record_stage_end(now_us);
        if let Some(ref mut smp) = self.smp {
            if smp.parked_mask() != 0 || smp.state() == RendezvousState::Parking {
                let _ = smp.abort_and_unpark();
            }
        }
        self.last_timestamp_us = now_us;
        self.phase_start_us = now_us;
        self.phase = HandoffPhase::Aborted;
        self.abort_reason = Some(reason);
    }

    /// Explicitly validates and attempts a raw phase transition `self.phase -> target`.
    /// Enforces strict ordering and `< budget_us` deadline; refuses out-of-order
    /// transitions without mutating state.
    pub fn try_transition(&mut self, target: HandoffPhase, now_us: u64) -> Result<(), HandoffError> {
        self.check_clock(now_us)?;
        if !self.phase.can_advance_to(target) {
            return Err(HandoffError::InvalidPhaseTransition {
                from: self.phase,
                to: target,
            });
        }
        if target == HandoffPhase::ValidatingElf {
            self.handoff_start_us = Some(now_us);
        }
        self.check_budget(now_us)?;
        self.record_stage_end(now_us);
        self.phase = target;
        self.phase_start_us = now_us;
        self.last_timestamp_us = now_us;
        Ok(())
    }

    /// `Idle -> ValidatingElf`: begins the handoff clock.
    pub fn begin_validating_elf(&mut self, now_us: u64) -> Result<(), HandoffError> {
        self.try_transition(HandoffPhase::ValidatingElf, now_us)
    }

    /// `ValidatingElf -> StagingPages`: validates the relocation plan against all
    /// protected physical ranges BEFORE any CPU is quiesced or parked.
    /// If any protected region overlaps, cleanly aborts immediately.
    pub fn plan_and_stage_pages(
        &mut self,
        planner: &KernelHandoffPlanner,
        now_us: u64,
    ) -> Result<&RelocationPlan, HandoffError> {
        self.check_clock(now_us)?;
        if self.phase != HandoffPhase::ValidatingElf {
            return Err(HandoffError::InvalidPhaseTransition {
                from: self.phase,
                to: HandoffPhase::StagingPages,
            });
        }
        self.check_budget(now_us)?;

        let plan = match planner.plan() {
            Ok(p) => p,
            Err(err) => {
                self.enter_aborted(now_us, err.clone());
                return Err(err);
            }
        };

        self.record_stage_end(now_us);
        self.plan = Some(plan);
        self.phase = HandoffPhase::StagingPages;
        self.phase_start_us = now_us;
        self.last_timestamp_us = now_us;
        Ok(self.plan.as_ref().expect("plan just stored"))
    }

    /// `StagingPages -> ParkingSmp`: installs the [`SmpRendezvous`] tracker and
    /// dispatches the NMI/IPI park signal to all secondary cores.
    pub fn begin_parking_smp(
        &mut self,
        mut smp: SmpRendezvous,
        now_us: u64,
    ) -> Result<u64, HandoffError> {
        self.check_clock(now_us)?;
        if self.phase != HandoffPhase::StagingPages {
            return Err(HandoffError::InvalidPhaseTransition {
                from: self.phase,
                to: HandoffPhase::ParkingSmp,
            });
        }
        self.check_budget(now_us)?;

        let ipi_mask = smp.dispatch_park_ipi(now_us)?;
        self.record_stage_end(now_us);
        self.smp = Some(smp);
        self.phase = HandoffPhase::ParkingSmp;
        self.phase_start_us = now_us;
        self.last_timestamp_us = now_us;
        Ok(ipi_mask)
    }

    /// Records a secondary core parking acknowledgment during `ParkingSmp`.
    /// On timeout or budget overrun, cleanly aborts and unparks all cores.
    pub fn acknowledge_smp_core(
        &mut self,
        core_id: u8,
        now_us: u64,
    ) -> Result<bool, HandoffError> {
        self.check_clock(now_us)?;
        if self.phase != HandoffPhase::ParkingSmp {
            return Err(HandoffError::InvalidPhaseTransition {
                from: self.phase,
                to: HandoffPhase::ParkingSmp,
            });
        }
        self.check_budget(now_us)?;
        self.last_timestamp_us = now_us;

        let res = {
            let smp = self.smp.as_mut().ok_or(HandoffError::InvalidPhaseTransition {
                from: self.phase,
                to: HandoffPhase::ParkingSmp,
            })?;
            smp.acknowledge_core_parked(core_id, now_us)
        };
        match res {
            Ok(all_parked) => Ok(all_parked),
            Err(err @ HandoffError::SmpParkTimeout { .. }) => {
                self.enter_aborted(now_us, err.clone());
                Err(err)
            }
            Err(err) => Err(err),
        }
    }

    /// Polls SMP park progress during `ParkingSmp`. If a core is stuck beyond
    /// `max_park_us`, cleanly aborts and unparks all parked cores without downtime.
    pub fn poll_smp_park(&mut self, now_us: u64) -> Result<bool, HandoffError> {
        self.check_clock(now_us)?;
        if self.phase != HandoffPhase::ParkingSmp {
            return Err(HandoffError::InvalidPhaseTransition {
                from: self.phase,
                to: HandoffPhase::ParkingSmp,
            });
        }
        self.check_budget(now_us)?;
        self.last_timestamp_us = now_us;

        let res = {
            let smp = self.smp.as_mut().ok_or(HandoffError::InvalidPhaseTransition {
                from: self.phase,
                to: HandoffPhase::ParkingSmp,
            })?;
            smp.check_progress(now_us)
        };
        match res {
            Ok(all_parked) => Ok(all_parked),
            Err(err @ HandoffError::SmpParkTimeout { .. }) => {
                self.enter_aborted(now_us, err.clone());
                Err(err)
            }
            Err(err) => Err(err),
        }
    }

    /// `ParkingSmp -> ExportingSxkc`: enforces that every secondary core is parked
    /// and that the `< 50 ms` handoff budget has not been exceeded.
    pub fn begin_exporting_sxkc(&mut self, now_us: u64) -> Result<(), HandoffError> {
        self.check_clock(now_us)?;
        if self.phase != HandoffPhase::ParkingSmp {
            return Err(HandoffError::InvalidPhaseTransition {
                from: self.phase,
                to: HandoffPhase::ExportingSxkc,
            });
        }
        self.check_budget(now_us)?;

        let missing = match &self.smp {
            Some(smp) if smp.all_secondaries_parked() => 0,
            Some(smp) => smp.missing_cores_mask(),
            None => u64::MAX,
        };
        if missing != 0 {
            return Err(HandoffError::SmpNotParked {
                missing_mask: missing,
            });
        }

        self.record_stage_end(now_us);
        self.phase = HandoffPhase::ExportingSxkc;
        self.phase_start_us = now_us;
        self.last_timestamp_us = now_us;
        Ok(())
    }

    /// `ExportingSxkc -> JumpingTrampoline`: commits to executing the physical
    /// relocation trampoline if the `< 50 ms` budget still holds.
    pub fn begin_jumping_trampoline(&mut self, now_us: u64) -> Result<(), HandoffError> {
        self.try_transition(HandoffPhase::JumpingTrampoline, now_us)
    }

    /// `JumpingTrampoline -> Hydrated`: marks the replacement kernel hydrated and
    /// verifies the total handoff completed strictly within `< 50 ms`.
    pub fn complete_hydrated(&mut self, now_us: u64) -> Result<(), HandoffError> {
        self.try_transition(HandoffPhase::Hydrated, now_us)
    }

    /// Cleanly aborts an in-flight handoff before trampoline commit, unparking
    /// any parked SMP cores with zero downtime.
    pub fn abort(&mut self, now_us: u64, reason: HandoffError) -> Result<(), HandoffError> {
        self.check_clock(now_us)?;
        if self.phase.is_terminal() || self.phase == HandoffPhase::Idle {
            return Err(HandoffError::InvalidPhaseTransition {
                from: self.phase,
                to: HandoffPhase::Aborted,
            });
        }
        self.enter_aborted(now_us, reason);
        Ok(())
    }
}

impl Default for HandoffStateMachine {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_protected_regions() -> Vec<PhysRegion> {
        alloc::vec![
            PhysRegion::new(
                0x0010_0000,
                0x0004_0000,
                ProtectedRegionKind::UserPageDirectory,
                "user-pd-silk-shell",
            )
            .unwrap(),
            PhysRegion::new(
                0x0080_0000,
                0x0010_0000,
                ProtectedRegionKind::DmaBuffer,
                "nvme-dma-ring0",
            )
            .unwrap(),
            PhysRegion::new(
                0x0400_0000,
                0x0080_0000,
                ProtectedRegionKind::ActiveFramebuffer,
                "fb0-1920x1080x32",
            )
            .unwrap(),
            PhysRegion::new(
                0x0100_0000,
                0x0002_0000,
                ProtectedRegionKind::SxkcCapsule,
                "sxkc-v1-capsule",
            )
            .unwrap(),
            PhysRegion::new(
                0x0008_0000,
                0x0000_2000,
                ProtectedRegionKind::TrampolineCode,
                "handoff-trampoline",
            )
            .unwrap(),
        ]
    }

    #[test]
    fn test_collision_free_relocation_plan_multi_segment() {
        let mut planner = KernelHandoffPlanner::new(0x0200_0000, 0x0008_0000, 0x0100_0000);
        for reg in sample_protected_regions() {
            planner.add_protected_region(reg);
        }

        // Three collision-free PT_LOAD segments (.text, .rodata, .data + .bss).
        planner.add_load_segment(ElfLoadSegment {
            segment_index: 0,
            scratch_phys: 0x1000_0000,
            dest_phys: 0x0200_0000,
            file_size: 0x0010_0000,
            mem_size: 0x0010_0000,
            flags: PF_R | PF_X,
        });
        planner.add_load_segment(ElfLoadSegment {
            segment_index: 1,
            scratch_phys: 0x1010_0000,
            dest_phys: 0x0210_0000,
            file_size: 0x0004_0000,
            mem_size: 0x0004_0000,
            flags: PF_R,
        });
        planner.add_load_segment(ElfLoadSegment {
            segment_index: 2,
            scratch_phys: 0x1014_0000,
            dest_phys: 0x0220_0000,
            file_size: 0x0002_0000,
            mem_size: 0x0006_0000,
            flags: PF_R | PF_W,
        });

        let plan = planner.plan().expect("collision-free plan should succeed");
        assert_eq!(plan.moves.len(), 3);
        assert_eq!(plan.total_copy_bytes, 0x0016_0000);
        assert_eq!(plan.total_zero_bytes, 0x0004_0000);
        assert_eq!(plan.entry_point_phys, 0x0200_0000);
        assert_eq!(plan.trampoline_phys, 0x0008_0000);
        assert_eq!(plan.sxkc_phys, 0x0100_0000);
        assert_eq!(plan.moves[2].zero_fill_start, 0x0222_0000);
        assert_eq!(plan.moves[2].zero_fill_len, 0x0004_0000);
        assert!(plan.moves.iter().all(|m| !m.is_bounce));
    }

    #[test]
    fn test_overlap_with_user_pd_refused_before_quiesce() {
        let mut planner = KernelHandoffPlanner::new(0x0012_0000, 0x0008_0000, 0x0100_0000);
        for reg in sample_protected_regions() {
            planner.add_protected_region(reg);
        }
        // Overlaps user-pd-silk-shell [0x0010_0000..0x0014_0000).
        planner.add_load_segment(ElfLoadSegment {
            segment_index: 0,
            scratch_phys: 0x1000_0000,
            dest_phys: 0x0012_0000,
            file_size: 0x0004_0000,
            mem_size: 0x0004_0000,
            flags: PF_R | PF_X,
        });

        let mut sm = HandoffStateMachine::new();
        sm.begin_validating_elf(1_000).unwrap();
        let err = sm.plan_and_stage_pages(&planner, 1_400).unwrap_err();
        match err {
            HandoffError::ProtectedRegionOverlap {
                segment_index: 0,
                protected_kind: ProtectedRegionKind::UserPageDirectory,
                ref protected_label,
                ..
            } => assert_eq!(protected_label, "user-pd-silk-shell"),
            other => panic!("expected UserPageDirectory overlap, got {other:?}"),
        }
        // State machine aborted cleanly BEFORE ever entering ParkingSmp.
        assert_eq!(sm.phase(), HandoffPhase::Aborted);
        assert!(sm.smp_rendezvous().is_none());
    }

    #[test]
    fn test_overlap_with_dma_buffer_refused() {
        let mut planner = KernelHandoffPlanner::new(0x0200_0000, 0x0008_0000, 0x0100_0000);
        for reg in sample_protected_regions() {
            planner.add_protected_region(reg);
        }
        // Overlaps nvme-dma-ring0 [0x0080_0000..0x0090_0000).
        planner.add_load_segment(ElfLoadSegment {
            segment_index: 1,
            scratch_phys: 0x1000_0000,
            dest_phys: 0x0088_0000,
            file_size: 0x0002_0000,
            mem_size: 0x0002_0000,
            flags: PF_R | PF_W,
        });

        let err = planner.plan().unwrap_err();
        assert!(matches!(
            err,
            HandoffError::ProtectedRegionOverlap {
                segment_index: 1,
                protected_kind: ProtectedRegionKind::DmaBuffer,
                ..
            }
        ));
    }

    #[test]
    fn test_overlap_with_active_framebuffer_refused_including_partial_page() {
        let mut planner = KernelHandoffPlanner::new(0x0200_0000, 0x0008_0000, 0x0100_0000);
        for reg in sample_protected_regions() {
            planner.add_protected_region(reg);
        }
        // Ends 16 bytes inside the last page before framebuffer? No, starts 16 bytes
        // into the framebuffer's first 4 KiB page [0x0400_0000..0x0480_0000).
        planner.add_load_segment(ElfLoadSegment {
            segment_index: 2,
            scratch_phys: 0x1000_0000,
            dest_phys: 0x03FF_F800,
            file_size: 0x0000_0810,
            mem_size: 0x0000_0810,
            flags: PF_R,
        });

        let err = planner.plan().unwrap_err();
        assert!(matches!(
            err,
            HandoffError::ProtectedRegionOverlap {
                segment_index: 2,
                protected_kind: ProtectedRegionKind::ActiveFramebuffer,
                ..
            }
        ));
    }

    #[test]
    fn test_overlap_with_sxkc_capsule_and_duplicate_segment_dest_refused() {
        // 1. SXKC capsule overlap.
        let mut planner = KernelHandoffPlanner::new(0x0200_0000, 0x0008_0000, 0x0100_0000);
        for reg in sample_protected_regions() {
            planner.add_protected_region(reg);
        }
        planner.add_load_segment(ElfLoadSegment {
            segment_index: 0,
            scratch_phys: 0x1000_0000,
            dest_phys: 0x0101_0000,
            file_size: 0x0001_0000,
            mem_size: 0x0001_0000,
            flags: PF_R,
        });
        assert!(matches!(
            planner.plan().unwrap_err(),
            HandoffError::ProtectedRegionOverlap {
                protected_kind: ProtectedRegionKind::SxkcCapsule,
                ..
            }
        ));

        // 2. Two PT_LOAD segments claiming overlapping destination pages.
        let mut planner2 = KernelHandoffPlanner::new(0x0200_0000, 0x0008_0000, 0x0100_0000);
        planner2.add_load_segment(ElfLoadSegment {
            segment_index: 0,
            scratch_phys: 0x1000_0000,
            dest_phys: 0x0200_0000,
            file_size: 0x0002_0000,
            mem_size: 0x0002_0000,
            flags: PF_R | PF_X,
        });
        planner2.add_load_segment(ElfLoadSegment {
            segment_index: 1,
            scratch_phys: 0x1004_0000,
            dest_phys: 0x0201_F000,
            file_size: 0x0001_0000,
            mem_size: 0x0001_0000,
            flags: PF_R,
        });
        assert_eq!(
            planner2.plan().unwrap_err(),
            HandoffError::SegmentDestinationOverlap {
                first_segment: 0,
                second_segment: 1,
            }
        );
    }

    #[test]
    fn test_scratch_dest_dependency_ordering_and_bounce_cycle_break() {
        // Non-cyclic dependency: seg 0 dest == seg 1 scratch -> seg 1 must move first.
        let mut planner = KernelHandoffPlanner::new(0x0200_0000, 0x0008_0000, 0x0100_0000);
        planner.add_load_segment(ElfLoadSegment {
            segment_index: 0,
            scratch_phys: 0x1000_0000,
            dest_phys: 0x1010_0000,
            file_size: 0x0001_0000,
            mem_size: 0x0001_0000,
            flags: PF_R | PF_X,
        });
        planner.add_load_segment(ElfLoadSegment {
            segment_index: 1,
            scratch_phys: 0x1010_0000,
            dest_phys: 0x1020_0000,
            file_size: 0x0001_0000,
            mem_size: 0x0001_0000,
            flags: PF_R,
        });
        let plan = planner.plan().unwrap();
        assert_eq!(plan.moves.len(), 2);
        assert_eq!(plan.moves[0].segment_index, 1);
        assert_eq!(plan.moves[1].segment_index, 0);

        // Mutual swap cycle (seg 0 <-> seg 1): fails without bounce pool, succeeds with one.
        let mut cyclic = KernelHandoffPlanner::new(0x0200_0000, 0x0008_0000, 0x0100_0000);
        cyclic.add_load_segment(ElfLoadSegment {
            segment_index: 0,
            scratch_phys: 0x2000_0000,
            dest_phys: 0x2010_0000,
            file_size: 0x0001_0000,
            mem_size: 0x0001_0000,
            flags: PF_R | PF_X,
        });
        cyclic.add_load_segment(ElfLoadSegment {
            segment_index: 1,
            scratch_phys: 0x2010_0000,
            dest_phys: 0x2000_0000,
            file_size: 0x0001_0000,
            mem_size: 0x0001_0000,
            flags: PF_R,
        });
        assert!(matches!(
            cyclic.plan().unwrap_err(),
            HandoffError::RelocationCycle { .. }
        ));

        cyclic.set_bounce_pool(0x3000_0000, 0x0010_0000).unwrap();
        let bounce_plan = cyclic.plan().unwrap();
        assert_eq!(bounce_plan.moves.len(), 3);
        assert!(bounce_plan.moves[0].is_bounce);
        assert_eq!(bounce_plan.moves[0].dest_phys, 0x3000_0000);
        assert_eq!(bounce_plan.moves[1].segment_index, 1);
        assert_eq!(bounce_plan.moves[2].segment_index, 0);
        assert_eq!(bounce_plan.moves[2].src_phys, 0x3000_0000);
        assert_eq!(bounce_plan.moves[2].dest_phys, 0x2010_0000);
    }

    #[test]
    fn test_smp_16_core_rendezvous_park_and_jump() {
        let mut planner = KernelHandoffPlanner::new(0x0200_0000, 0x0008_0000, 0x0100_0000);
        for reg in sample_protected_regions() {
            planner.add_protected_region(reg);
        }
        planner.add_load_segment(ElfLoadSegment {
            segment_index: 0,
            scratch_phys: 0x1000_0000,
            dest_phys: 0x0200_0000,
            file_size: 0x0008_0000,
            mem_size: 0x000A_0000,
            flags: PF_R | PF_X,
        });

        let mut sm = HandoffStateMachine::new();
        sm.begin_validating_elf(10_000).unwrap();
        sm.plan_and_stage_pages(&planner, 13_500).unwrap();

        let smp = SmpRendezvous::with_core_count(16, 0).unwrap();
        assert_eq!(smp.online_mask(), 0xFFFF);
        assert_eq!(smp.expected_parked_mask(), 0xFFFE);

        let ipi_mask = sm.begin_parking_smp(smp, 16_000).unwrap();
        assert_eq!(ipi_mask, 0xFFFE);

        // Cores 1..=15 acknowledge park over 1_500 us (well within 5_000 us limit).
        for core in 1u8..16 {
            let t = 16_000 + u64::from(core) * 100;
            let all_parked = sm.acknowledge_smp_core(core, t).unwrap();
            assert_eq!(all_parked, core == 15);
        }

        let smp_ref = sm.smp_rendezvous().unwrap();
        assert!(smp_ref.all_secondaries_parked());
        assert_eq!(
            smp_ref.parked_mask(),
            smp_ref.online_mask() & !(1u64 << smp_ref.bsp_core())
        );
        assert_eq!(smp_ref.elapsed_us(), 1_500);

        sm.begin_exporting_sxkc(18_000).unwrap();
        sm.begin_jumping_trampoline(26_000).unwrap();
        sm.complete_hydrated(38_500).unwrap();

        assert_eq!(sm.phase(), HandoffPhase::Hydrated);
        assert_eq!(sm.total_elapsed_us(), 28_500);
        assert!(sm.total_elapsed_us() < DEFAULT_HANDOFF_BUDGET_US);
        assert_eq!(sm.stage_telemetry().len(), 5);
        assert_eq!(sm.sum_stage_durations_us(), 28_500);
    }

    #[test]
    fn test_smp_64_core_full_mask_and_single_core_fast_path() {
        // 64-core full mask with BSP on core 63.
        let mut smp64 = SmpRendezvous::with_core_count(64, 63).unwrap();
        assert_eq!(smp64.online_mask(), u64::MAX);
        assert_eq!(smp64.expected_parked_mask(), u64::MAX ^ (1u64 << 63));
        let target = smp64.dispatch_park_ipi(0).unwrap();
        assert_eq!(target, u64::MAX ^ (1u64 << 63));
        for core in 0u8..63 {
            let done = smp64
                .acknowledge_core_parked(core, u64::from(core) * 50)
                .unwrap();
            assert_eq!(done, core == 62);
        }
        assert!(smp64.all_secondaries_parked());

        // Single-core fast path: immediately AllParked upon dispatch.
        let mut smp1 = SmpRendezvous::with_core_count(1, 0).unwrap();
        assert_eq!(smp1.dispatch_park_ipi(500).unwrap(), 0);
        assert_eq!(smp1.state(), RendezvousState::AllParked);
        assert!(smp1.all_secondaries_parked());
    }

    #[test]
    fn test_stuck_core_timeout_clean_abort_and_unpark() {
        let mut planner = KernelHandoffPlanner::new(0x0200_0000, 0x0008_0000, 0x0100_0000);
        planner.add_load_segment(ElfLoadSegment {
            segment_index: 0,
            scratch_phys: 0x1000_0000,
            dest_phys: 0x0200_0000,
            file_size: 0x0001_0000,
            mem_size: 0x0001_0000,
            flags: PF_R | PF_X,
        });

        let mut sm = HandoffStateMachine::new();
        sm.begin_validating_elf(0).unwrap();
        sm.plan_and_stage_pages(&planner, 1_000).unwrap();

        let smp = SmpRendezvous::with_core_count(16, 0).unwrap();
        sm.begin_parking_smp(smp, 2_000).unwrap();

        // All secondary cores EXCEPT core 11 acknowledge park.
        for core in 1u8..16 {
            if core == 11 {
                continue;
            }
            let done = sm
                .acknowledge_smp_core(core, 2_000 + u64::from(core) * 100)
                .unwrap();
            assert!(!done);
        }

        // At 5_000 us elapsed (t = 7_000), still within deadline, not yet timed out.
        assert!(!sm.poll_smp_park(7_000).unwrap());

        // At 5_001 us elapsed (t = 7_001), core 11 is stuck -> clean abort & unpark.
        let err = sm.poll_smp_park(7_001).unwrap_err();
        let expected_unparked = 0xFFFEu64 & !(1u64 << 11);
        assert_eq!(
            err,
            HandoffError::SmpParkTimeout {
                missing_mask: 1u64 << 11,
                unparked_mask: expected_unparked,
                elapsed_us: 5_001,
                max_park_us: DEFAULT_MAX_PARK_US,
            }
        );

        assert_eq!(sm.phase(), HandoffPhase::Aborted);
        let smp_after = sm.smp_rendezvous().unwrap();
        assert_eq!(smp_after.state(), RendezvousState::AbortedUnparked);
        assert!(smp_after.unpark_dispatched());
        assert_eq!(smp_after.parked_mask(), 0);
        assert_eq!(smp_after.last_unparked_mask(), expected_unparked);
    }

    #[test]
    fn test_budget_50ms_deadline_enforcement_exact_boundary() {
        let mut planner = KernelHandoffPlanner::new(0x0200_0000, 0x0008_0000, 0x0100_0000);
        planner.add_load_segment(ElfLoadSegment {
            segment_index: 0,
            scratch_phys: 0x1000_0000,
            dest_phys: 0x0200_0000,
            file_size: 0x0001_0000,
            mem_size: 0x0001_0000,
            flags: PF_R | PF_X,
        });

        // 49_999 us total (< 50 ms) MUST succeed.
        let mut sm_ok = HandoffStateMachine::new();
        sm_ok.begin_validating_elf(100_000).unwrap();
        sm_ok.plan_and_stage_pages(&planner, 110_000).unwrap();
        sm_ok
            .begin_parking_smp(SmpRendezvous::with_core_count(1, 0).unwrap(), 120_000)
            .unwrap();
        sm_ok.begin_exporting_sxkc(130_000).unwrap();
        sm_ok.begin_jumping_trampoline(140_000).unwrap();
        sm_ok.complete_hydrated(149_999).unwrap();
        assert_eq!(sm_ok.phase(), HandoffPhase::Hydrated);
        assert_eq!(sm_ok.total_elapsed_us(), 49_999);

        // 50_000 us total (>= 50 ms) MUST be refused and unpark SMP cores.
        let mut sm_over = HandoffStateMachine::new();
        sm_over.begin_validating_elf(100_000).unwrap();
        sm_over.plan_and_stage_pages(&planner, 110_000).unwrap();
        let smp = SmpRendezvous::with_core_count(4, 0).unwrap();
        sm_over.begin_parking_smp(smp, 120_000).unwrap();
        sm_over.acknowledge_smp_core(1, 120_500).unwrap();
        sm_over.acknowledge_smp_core(2, 121_000).unwrap();
        sm_over.acknowledge_smp_core(3, 121_500).unwrap();
        sm_over.begin_exporting_sxkc(130_000).unwrap();

        let err = sm_over.begin_jumping_trampoline(150_000).unwrap_err();
        assert_eq!(
            err,
            HandoffError::BudgetExceeded {
                elapsed_us: 50_000,
                budget_us: 50_000,
                phase: HandoffPhase::ExportingSxkc,
            }
        );
        assert_eq!(sm_over.phase(), HandoffPhase::Aborted);
        // Parked cores were cleanly unparked on budget overrun.
        let smp_after = sm_over.smp_rendezvous().unwrap();
        assert_eq!(smp_after.parked_mask(), 0);
        assert!(smp_after.unpark_dispatched());
    }

    #[test]
    fn test_out_of_order_phase_transitions_refused() {
        let mut sm = HandoffStateMachine::new();

        // Skipping Idle -> ParkingSmp or Idle -> Hydrated refused.
        assert_eq!(
            sm.try_transition(HandoffPhase::ParkingSmp, 100).unwrap_err(),
            HandoffError::InvalidPhaseTransition {
                from: HandoffPhase::Idle,
                to: HandoffPhase::ParkingSmp,
            }
        );
        assert_eq!(sm.phase(), HandoffPhase::Idle);

        // Valid Idle -> ValidatingElf.
        sm.begin_validating_elf(100).unwrap();

        // Skipping ValidatingElf -> JumpingTrampoline refused.
        assert_eq!(
            sm.try_transition(HandoffPhase::JumpingTrampoline, 200)
                .unwrap_err(),
            HandoffError::InvalidPhaseTransition {
                from: HandoffPhase::ValidatingElf,
                to: HandoffPhase::JumpingTrampoline,
            }
        );

        // Backward ValidatingElf -> Idle refused.
        assert_eq!(
            sm.try_transition(HandoffPhase::Idle, 200).unwrap_err(),
            HandoffError::InvalidPhaseTransition {
                from: HandoffPhase::ValidatingElf,
                to: HandoffPhase::Idle,
            }
        );

        // Terminal Aborted state cannot transition further.
        sm.abort(300, HandoffError::NoLoadSegments).unwrap();
        assert_eq!(sm.phase(), HandoffPhase::Aborted);
        assert_eq!(
            sm.begin_validating_elf(400).unwrap_err(),
            HandoffError::InvalidPhaseTransition {
                from: HandoffPhase::Aborted,
                to: HandoffPhase::ValidatingElf,
            }
        );
    }

    #[test]
    fn test_export_sxkc_refused_if_smp_not_all_parked() {
        let mut planner = KernelHandoffPlanner::new(0x0200_0000, 0x0008_0000, 0x0100_0000);
        planner.add_load_segment(ElfLoadSegment {
            segment_index: 0,
            scratch_phys: 0x1000_0000,
            dest_phys: 0x0200_0000,
            file_size: 0x0001_0000,
            mem_size: 0x0001_0000,
            flags: PF_R | PF_X,
        });

        let mut sm = HandoffStateMachine::new();
        sm.begin_validating_elf(0).unwrap();
        sm.plan_and_stage_pages(&planner, 500).unwrap();
        sm.begin_parking_smp(SmpRendezvous::with_core_count(4, 0).unwrap(), 1_000)
            .unwrap();
        sm.acknowledge_smp_core(1, 1_100).unwrap();

        // Cores 2 and 3 are still running -> ExportingSxkc must be refused.
        assert_eq!(
            sm.begin_exporting_sxkc(1_200).unwrap_err(),
            HandoffError::SmpNotParked {
                missing_mask: (1 << 2) | (1 << 3),
            }
        );
        assert_eq!(sm.phase(), HandoffPhase::ParkingSmp);
    }

    #[test]
    fn test_non_monotonic_clock_rejected() {
        let mut sm = HandoffStateMachine::new();
        sm.begin_validating_elf(5_000).unwrap();
        assert_eq!(
            sm.try_transition(HandoffPhase::StagingPages, 4_999)
                .unwrap_err(),
            HandoffError::NonMonotonicClock {
                previous_us: 5_000,
                current_us: 4_999,
            }
        );
    }

    #[test]
    fn test_invalid_smp_and_segment_configurations_rejected() {
        assert!(matches!(
            SmpRendezvous::new(0, 0, 5_000).unwrap_err(),
            HandoffError::InvalidSmpConfig { .. }
        ));
        assert!(matches!(
            SmpRendezvous::new(0b1110, 0, 5_000).unwrap_err(),
            HandoffError::InvalidSmpConfig { .. }
        ));
        assert!(matches!(
            SmpRendezvous::new(u64::MAX, 64, 5_000).unwrap_err(),
            HandoffError::InvalidSmpConfig { .. }
        ));
        assert!(matches!(
            SmpRendezvous::with_core_count(0, 0).unwrap_err(),
            HandoffError::InvalidSmpConfig { .. }
        ));
        assert!(matches!(
            SmpRendezvous::with_core_count(65, 0).unwrap_err(),
            HandoffError::InvalidSmpConfig { .. }
        ));

        let mut planner = KernelHandoffPlanner::new(0x0200_0000, 0x0008_0000, 0x0100_0000);
        assert_eq!(planner.plan().unwrap_err(), HandoffError::NoLoadSegments);

        planner.add_load_segment(ElfLoadSegment {
            segment_index: 0,
            scratch_phys: 0x1000_0000,
            dest_phys: 0x0200_0000,
            file_size: 0x2000,
            mem_size: 0x1000,
            flags: PF_R,
        });
        assert!(matches!(
            planner.plan().unwrap_err(),
            HandoffError::InvalidElfSegment {
                segment_index: 0,
                ..
            }
        ));
    }
}
