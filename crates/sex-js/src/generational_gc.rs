// SPDX-License-Identifier: GPL-3.0-only
//! Generational Nursery + Incremental Tri-Color Mark-Sweep Garbage Collector.
//!
//! Designed for `#![no_std]` + `alloc` JS engine heaps:
//! - **Fast bump-style Nursery**: young allocations bump a linear cursor inside a
//!   contiguous semi-space arena (`from_space` / `to_space`). Short-lived objects
//!   die without ever touching the tenured heap.
//! - **Minor GC Scavenge & Survivor Promotion**: evacuates reachable nursery objects
//!   into `to_space`, incrementing their survival age and promoting survivors that
//!   reach `tenure_threshold` into the tenured old generation while keeping every
//!   [`GcRef`] handle stable and epoch-checked.
//! - **Write-Barrier Remembered Set**: [`GenGcHeap::write_barrier`] records
//!   old-to-young references (`Tenured -> Nursery`) in a deduplicated remembered set
//!   so minor GC never scans the full old generation. During an active incremental
//!   major mark phase, the same barrier enforces the Dijkstra strong tri-color
//!   invariant (`Black -> White` shades the child `Gray`).
//! - **Incremental Tri-Color Mark-Sweep Major GC**: [`GenGcHeap::step_mark`] and
//!   [`GenGcHeap::step_sweep`] execute bounded work per frame (`work_budget`),
//!   eliminating stop-the-world pauses while reclaiming cyclic tenured garbage.

use alloc::vec;
use alloc::vec::Vec;

/// Alignment for bump-pointer allocations in the nursery arena (8 bytes).
const NURSERY_ALIGN: usize = 8;

/// Default nursery semi-space capacity (64 KiB).
pub const DEFAULT_NURSERY_CAPACITY: usize = 64 * 1024;

/// Default number of minor GC cycles a nursery object must survive before promotion.
pub const DEFAULT_TENURE_THRESHOLD: u8 = 2;

/// Epoch-checked opaque handle to a GC-managed object in [`GenGcHeap`].
///
/// Handles remain valid across minor GC evacuations and nursery-to-tenured
/// promotions. Once an object is reclaimed, its slot epoch increments so any
/// stale `GcRef` is safely detected by [`GenGcHeap::is_alive`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GcRef {
    index: u32,
    epoch: u32,
}

impl GcRef {
    /// Returns the raw slot index of this handle.
    #[inline]
    pub const fn index(self) -> u32 {
        self.index
    }

    /// Returns the allocation epoch of this handle.
    #[inline]
    pub const fn epoch(self) -> u32 {
        self.epoch
    }
}

/// Tri-color marking state for incremental major GC.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GcColor {
    /// Unvisited (candidate for reclamation if still white at end of marking).
    White,
    /// Reachable, queued on the gray worklist for child scanning.
    Gray,
    /// Reachable and all outgoing references have been shaded.
    Black,
}

/// Heap generation in which a live object currently resides.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Generation {
    /// Young bump-allocated semi-space.
    Nursery,
    /// Long-lived tenured generation collected by incremental major GC.
    Tenured,
}

/// Current phase of the incremental major GC state machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MajorPhase {
    /// No major collection is in progress.
    Idle,
    /// Incrementally draining the tri-color gray worklist.
    Marking,
    /// Incrementally sweeping white (unreachable) objects.
    Sweeping,
}

/// Tuning parameters for [`GenGcHeap`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GcConfig {
    /// Capacity of each nursery semi-space in bytes.
    pub nursery_capacity_bytes: usize,
    /// Number of minor GC survivals before an object is promoted to `Tenured`.
    pub tenure_threshold: u8,
    /// Objects larger than this byte threshold allocate directly into `Tenured`.
    pub large_object_threshold: usize,
}

impl Default for GcConfig {
    fn default() -> Self {
        Self {
            nursery_capacity_bytes: DEFAULT_NURSERY_CAPACITY,
            tenure_threshold: DEFAULT_TENURE_THRESHOLD,
            large_object_threshold: DEFAULT_NURSERY_CAPACITY / 2,
        }
    }
}

/// Runtime telemetry counters for [`GenGcHeap`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GcStats {
    /// Total minor (nursery scavenge) collections completed.
    pub minor_collections: u64,
    /// Total major (incremental mark-sweep) collections completed.
    pub major_collections: u64,
    /// Cumulative bytes allocated across nursery and tenured generations.
    pub bytes_allocated: u64,
    /// Cumulative bytes reclaimed by minor and major collections.
    pub bytes_reclaimed: u64,
    /// Cumulative objects allocated.
    pub objects_allocated: u64,
    /// Cumulative objects reclaimed.
    pub objects_reclaimed: u64,
    /// Cumulative objects promoted from nursery to tenured.
    pub objects_promoted: u64,
    /// Cumulative bytes promoted from nursery to tenured.
    pub bytes_promoted: u64,
    /// Number of write-barrier invocations that recorded an old->young edge or
    /// shaded a white child during incremental marking.
    pub write_barriers_triggered: u64,
    /// Total tenured objects inspected via the remembered set during minor GCs.
    pub remembered_set_scans: u64,
    /// Number of `step_mark` calls that performed marking work.
    pub mark_steps: u64,
    /// Number of `step_sweep` calls that performed sweeping work.
    pub sweep_steps: u64,
    /// Peak work units performed in any single incremental `step_mark` or `step_sweep`.
    pub max_step_work: u64,
}

#[derive(Clone, Debug)]
enum PayloadStorage {
    /// Byte slice `(offset, len)` inside the active nursery `from_space` bump buffer.
    Nursery { offset: usize, len: usize },
    /// Owned byte payload in the tenured generation.
    Tenured(Vec<u8>),
}

#[derive(Clone, Debug)]
struct ObjectRecord {
    tag: u32,
    size_bytes: usize,
    generation: Generation,
    color: GcColor,
    age: u8,
    in_remembered_set: bool,
    scavenge_marked: bool,
    children: Vec<GcRef>,
    payload: PayloadStorage,
}

#[derive(Clone, Debug)]
struct Slot {
    epoch: u32,
    object: Option<ObjectRecord>,
}

/// Generational Nursery + Incremental Tri-Color Mark-Sweep GC Heap.
pub struct GenGcHeap {
    config: GcConfig,
    slots: Vec<Slot>,
    free_slots: Vec<u32>,

    // Bump-pointer nursery semi-spaces.
    from_space: Vec<u8>,
    to_space: Vec<u8>,
    bump_ptr: usize,
    nursery_refs: Vec<GcRef>,

    // Registered GC roots.
    roots: Vec<GcRef>,

    // Remembered set of Tenured objects that hold references to Nursery objects.
    remembered_set: Vec<GcRef>,

    // Incremental tri-color major GC state.
    major_phase: MajorPhase,
    gray_stack: Vec<GcRef>,
    sweep_cursor: usize,

    // Counts & telemetry.
    tenured_count: usize,
    stats: GcStats,
}

impl Default for GenGcHeap {
    fn default() -> Self {
        Self::new()
    }
}

#[inline]
const fn align_up(size: usize, align: usize) -> usize {
    let min_size = if size < align { align } else { size };
    (min_size + (align - 1)) & !(align - 1)
}

impl GenGcHeap {
    /// Creates a new generational GC heap with [`GcConfig::default`].
    pub fn new() -> Self {
        Self::with_config(GcConfig::default())
    }

    /// Creates a new generational GC heap with custom configuration.
    pub fn with_config(mut config: GcConfig) -> Self {
        if config.nursery_capacity_bytes < NURSERY_ALIGN * 4 {
            config.nursery_capacity_bytes = NURSERY_ALIGN * 4;
        }
        if config.tenure_threshold == 0 {
            config.tenure_threshold = 1;
        }
        if config.large_object_threshold == 0
            || config.large_object_threshold > config.nursery_capacity_bytes
        {
            config.large_object_threshold = config.nursery_capacity_bytes / 2;
        }
        Self {
            from_space: vec![0u8; config.nursery_capacity_bytes],
            to_space: vec![0u8; config.nursery_capacity_bytes],
            bump_ptr: 0,
            nursery_refs: Vec::new(),
            slots: Vec::new(),
            free_slots: Vec::new(),
            roots: Vec::new(),
            remembered_set: Vec::new(),
            major_phase: MajorPhase::Idle,
            gray_stack: Vec::new(),
            sweep_cursor: 0,
            tenured_count: 0,
            stats: GcStats::default(),
            config,
        }
    }

    /// Returns the heap's configuration.
    #[inline]
    pub const fn config(&self) -> GcConfig {
        self.config
    }

    /// Returns a snapshot of GC telemetry counters.
    #[inline]
    pub const fn stats(&self) -> GcStats {
        self.stats
    }

    /// Returns the current phase of incremental major GC.
    #[inline]
    pub const fn major_phase(&self) -> MajorPhase {
        self.major_phase
    }

    /// Bytes currently bump-allocated in the nursery `from_space`.
    #[inline]
    pub const fn nursery_used_bytes(&self) -> usize {
        self.bump_ptr
    }

    /// Configured nursery semi-space capacity in bytes.
    #[inline]
    pub const fn nursery_capacity_bytes(&self) -> usize {
        self.config.nursery_capacity_bytes
    }

    /// Number of live objects currently in the nursery.
    #[inline]
    pub fn nursery_object_count(&self) -> usize {
        self.nursery_refs.len()
    }

    /// Number of live objects currently in the tenured generation.
    #[inline]
    pub const fn tenured_object_count(&self) -> usize {
        self.tenured_count
    }

    /// Total number of live objects across both generations.
    #[inline]
    pub fn live_object_count(&self) -> usize {
        self.nursery_refs.len() + self.tenured_count
    }

    /// Number of tenured objects currently tracked in the write-barrier remembered set.
    #[inline]
    pub fn remembered_set_len(&self) -> usize {
        self.remembered_set.len()
    }

    /// Number of objects currently queued on the incremental major GC gray stack.
    #[inline]
    pub fn gray_stack_len(&self) -> usize {
        self.gray_stack.len()
    }

    /// Returns `true` if the nursery does not have enough bump space for `bytes`.
    #[inline]
    pub fn needs_minor_gc(&self, next_alloc_bytes: usize) -> bool {
        let aligned = align_up(next_alloc_bytes, NURSERY_ALIGN);
        aligned <= self.config.large_object_threshold
            && self.bump_ptr.saturating_add(aligned) > self.config.nursery_capacity_bytes
    }

    /// Allocates an object with default tag `0` and the given byte payload.
    pub fn alloc(&mut self, payload: &[u8]) -> GcRef {
        self.alloc_with_tag(0, payload)
    }

    /// Allocates an object with `tag` and `size_bytes` zero-initialized payload bytes.
    pub fn alloc_sized(&mut self, tag: u32, size_bytes: usize) -> GcRef {
        let aligned = align_up(size_bytes, NURSERY_ALIGN);
        self.alloc_internal(tag, None, size_bytes, aligned)
    }

    /// Allocates an object with `tag` and copies `payload` into its storage.
    ///
    /// Small objects use fast bump-pointer allocation in the nursery. If the nursery
    /// is full, a minor GC scavenge is triggered automatically; if the object is still
    /// too large or exceeds `large_object_threshold`, it allocates directly into the
    /// tenured generation.
    pub fn alloc_with_tag(&mut self, tag: u32, payload: &[u8]) -> GcRef {
        let aligned = align_up(payload.len(), NURSERY_ALIGN);
        self.alloc_internal(tag, Some(payload), payload.len(), aligned)
    }

    fn alloc_internal(
        &mut self,
        tag: u32,
        payload: Option<&[u8]>,
        payload_len: usize,
        aligned_size: usize,
    ) -> GcRef {
        let direct_tenured = if aligned_size > self.config.large_object_threshold {
            true
        } else if self.bump_ptr.saturating_add(aligned_size) > self.config.nursery_capacity_bytes {
            self.minor_gc();
            self.bump_ptr.saturating_add(aligned_size) > self.config.nursery_capacity_bytes
        } else {
            false
        };

        let slot_idx = self.acquire_slot_index();
        let initial_color = match self.major_phase {
            MajorPhase::Idle => GcColor::White,
            // New object has no children yet, so allocating it Black preserves the
            // strong tri-color invariant; any later edge triggers `write_barrier`.
            MajorPhase::Marking => GcColor::Black,
            // If the sweeper has not reached this slot yet, allocate Black so it
            // survives this sweep cycle (the sweeper will reset it to White).
            MajorPhase::Sweeping => {
                if slot_idx < self.sweep_cursor {
                    GcColor::White
                } else {
                    GcColor::Black
                }
            }
        };

        let (generation, storage) = if direct_tenured {
            let mut buf = vec![0u8; payload_len];
            if let Some(bytes) = payload {
                buf.copy_from_slice(bytes);
            }
            self.tenured_count += 1;
            (Generation::Tenured, PayloadStorage::Tenured(buf))
        } else {
            let offset = self.bump_ptr;
            self.bump_ptr += aligned_size;
            if let Some(bytes) = payload {
                self.from_space[offset..offset + payload_len].copy_from_slice(bytes);
            } else if payload_len > 0 {
                self.from_space[offset..offset + payload_len].fill(0);
            }
            (
                Generation::Nursery,
                PayloadStorage::Nursery {
                    offset,
                    len: payload_len,
                },
            )
        };

        let epoch = self.slots[slot_idx].epoch;
        let gc_ref = GcRef {
            index: slot_idx as u32,
            epoch,
        };
        self.slots[slot_idx].object = Some(ObjectRecord {
            tag,
            size_bytes: aligned_size,
            generation,
            color: initial_color,
            age: 0,
            in_remembered_set: false,
            scavenge_marked: false,
            children: Vec::new(),
            payload: storage,
        });

        if generation == Generation::Nursery {
            self.nursery_refs.push(gc_ref);
        }

        self.stats.objects_allocated += 1;
        self.stats.bytes_allocated += aligned_size as u64;
        gc_ref
    }

    fn acquire_slot_index(&mut self) -> usize {
        if let Some(idx) = self.free_slots.pop() {
            idx as usize
        } else {
            let idx = self.slots.len();
            self.slots.push(Slot {
                epoch: 1,
                object: None,
            });
            idx
        }
    }

    #[inline]
    fn get_object(&self, r: GcRef) -> Option<&ObjectRecord> {
        let slot = self.slots.get(r.index as usize)?;
        if slot.epoch != r.epoch {
            return None;
        }
        slot.object.as_ref()
    }

    #[inline]
    fn get_object_mut(&mut self, r: GcRef) -> Option<&mut ObjectRecord> {
        let slot = self.slots.get_mut(r.index as usize)?;
        if slot.epoch != r.epoch {
            return None;
        }
        slot.object.as_mut()
    }

    /// Returns `true` if `r` points to a currently live object.
    #[inline]
    pub fn is_alive(&self, r: GcRef) -> bool {
        self.get_object(r).is_some()
    }

    /// Returns the generation (`Nursery` or `Tenured`) of a live object.
    #[inline]
    pub fn generation(&self, r: GcRef) -> Option<Generation> {
        self.get_object(r).map(|o| o.generation)
    }

    /// Returns the tri-color marking state of a live object.
    #[inline]
    pub fn color(&self, r: GcRef) -> Option<GcColor> {
        self.get_object(r).map(|o| o.color)
    }

    /// Returns the survival age (minor GC cycles survived) of a live object.
    #[inline]
    pub fn age(&self, r: GcRef) -> Option<u8> {
        self.get_object(r).map(|o| o.age)
    }

    /// Returns the user tag of a live object.
    #[inline]
    pub fn tag(&self, r: GcRef) -> Option<u32> {
        self.get_object(r).map(|o| o.tag)
    }

    /// Returns the allocated byte size of a live object.
    #[inline]
    pub fn size_bytes(&self, r: GcRef) -> Option<usize> {
        self.get_object(r).map(|o| o.size_bytes)
    }

    /// Returns the payload bytes of a live object.
    pub fn payload(&self, r: GcRef) -> Option<&[u8]> {
        let obj = self.get_object(r)?;
        match &obj.payload {
            PayloadStorage::Nursery { offset, len } => Some(&self.from_space[*offset..*offset + *len]),
            PayloadStorage::Tenured(bytes) => Some(bytes.as_slice()),
        }
    }

    /// Returns the outgoing child references of a live object.
    #[inline]
    pub fn children(&self, r: GcRef) -> Option<&[GcRef]> {
        self.get_object(r).map(|o| o.children.as_slice())
    }

    /// Registers `r` as a GC root (idempotent).
    pub fn add_root(&mut self, r: GcRef) {
        if self.is_alive(r) && !self.roots.contains(&r) {
            self.roots.push(r);
            self.root_insertion_barrier(r);
        }
    }

    /// Keeps a root added in the middle of a major cycle (and what it reaches) alive.
    ///
    /// While marking, the root is shaded Gray so `step_mark` traces it. While sweeping,
    /// every object it reaches that the sweeper has not visited yet and that is still
    /// White is turned Black, so this sweep keeps it (the sweeper resets it to White).
    fn root_insertion_barrier(&mut self, r: GcRef) {
        match self.major_phase {
            MajorPhase::Idle => {}
            MajorPhase::Marking => self.shade_gray(r),
            MajorPhase::Sweeping => {
                let mut stack = vec![r];
                while let Some(cur) = stack.pop() {
                    if (cur.index as usize) < self.sweep_cursor {
                        // Already swept: it survived (or its handle is stale).
                        continue;
                    }
                    let children = match self.get_object_mut(cur) {
                        Some(obj) if obj.color == GcColor::White => {
                            obj.color = GcColor::Black;
                            obj.children.clone()
                        }
                        _ => continue,
                    };
                    stack.extend(children);
                }
            }
        }
    }

    /// Unregisters `r` from the GC root set.
    pub fn remove_root(&mut self, r: GcRef) {
        if let Some(pos) = self.roots.iter().position(|&x| x == r) {
            self.roots.swap_remove(pos);
        }
    }

    /// Returns the currently registered GC roots.
    #[inline]
    pub fn roots(&self) -> &[GcRef] {
        &self.roots
    }

    /// Adds a directed reference edge `parent -> child` and fires [`Self::write_barrier`].
    pub fn add_edge(&mut self, parent: GcRef, child: GcRef) -> bool {
        if !self.is_alive(parent) || !self.is_alive(child) {
            return false;
        }
        if let Some(obj) = self.get_object_mut(parent) {
            obj.children.push(child);
        }
        self.write_barrier(parent, child);
        true
    }

    /// Replaces all outgoing edges of `parent` with `children`, firing [`Self::write_barrier`]
    /// for each live child.
    pub fn set_children(&mut self, parent: GcRef, children: Vec<GcRef>) -> bool {
        if !self.is_alive(parent) {
            return false;
        }
        let filtered: Vec<GcRef> = children
            .into_iter()
            .filter(|&c| self.is_alive(c))
            .collect();
        if let Some(obj) = self.get_object_mut(parent) {
            obj.children = filtered.clone();
        }
        for child in filtered {
            self.write_barrier(parent, child);
        }
        true
    }

    /// Removes the first occurrence of edge `parent -> child`.
    pub fn remove_edge(&mut self, parent: GcRef, child: GcRef) -> bool {
        let Some(obj) = self.get_object_mut(parent) else {
            return false;
        };
        if let Some(pos) = obj.children.iter().position(|&c| c == child) {
            obj.children.swap_remove(pos);
            true
        } else {
            false
        }
    }

    /// Clears all outgoing edges of `parent`.
    pub fn clear_edges(&mut self, parent: GcRef) {
        if let Some(obj) = self.get_object_mut(parent) {
            obj.children.clear();
        }
    }

    /// Generational + Incremental Tri-Color Write Barrier.
    ///
    /// Must be called whenever a pointer `parent -> child` is stored:
    /// 1. **Generational remembered set**: if `parent` is `Tenured` and `child` is
    ///    `Nursery`, records `parent` in `remembered_set` so minor GC treats its
    ///    young children as roots without scanning the full old generation.
    /// 2. **Incremental marking (Dijkstra barrier)**: if major GC is in
    ///    [`MajorPhase::Marking`] and `parent` is `Black` while `child` is `White`,
    ///    shades `child` to `Gray` and pushes it onto `gray_stack`.
    pub fn write_barrier(&mut self, parent: GcRef, child: GcRef) {
        let Some((parent_gen, parent_color, already_remembered)) = self
            .get_object(parent)
            .map(|p| (p.generation, p.color, p.in_remembered_set))
        else {
            return;
        };
        let Some((child_gen, child_color)) = self
            .get_object(child)
            .map(|c| (c.generation, c.color))
        else {
            return;
        };

        let mut triggered = false;

        // 1. Generational old -> young remembered set.
        if parent_gen == Generation::Tenured
            && child_gen == Generation::Nursery
            && !already_remembered
        {
            if let Some(p) = self.get_object_mut(parent) {
                p.in_remembered_set = true;
            }
            self.remembered_set.push(parent);
            triggered = true;
        }

        // 2. Incremental tri-color insertion barrier (no Black -> White edge).
        if self.major_phase == MajorPhase::Marking
            && parent_color == GcColor::Black
            && child_color == GcColor::White
        {
            if let Some(c) = self.get_object_mut(child) {
                c.color = GcColor::Gray;
            }
            self.gray_stack.push(child);
            triggered = true;
        }

        if triggered {
            self.stats.write_barriers_triggered += 1;
        }
    }

    /// Runs a minor (nursery scavenge) GC using the heap's registered roots and
    /// write-barrier remembered set.
    pub fn minor_gc(&mut self) {
        self.minor_gc_with_roots(&[]);
    }

    /// Runs a minor (nursery scavenge) GC using registered roots, `extra_roots`,
    /// and the write-barrier remembered set.
    ///
    /// Never scans the full tenured generation: only tenured objects present in
    /// `remembered_set` are inspected for old->young pointers.
    pub fn minor_gc_with_roots(&mut self, extra_roots: &[GcRef]) {
        let mut worklist: Vec<GcRef> = Vec::new();

        // 1. Seed worklist from registered roots that point into the nursery.
        for i in 0..self.roots.len() {
            let r = self.roots[i];
            if self.mark_nursery_survivor(r) {
                worklist.push(r);
            }
        }

        // 2. Seed worklist from caller-supplied transient roots.
        for &r in extra_roots {
            if self.mark_nursery_survivor(r) {
                worklist.push(r);
            }
        }

        // 3. Seed worklist from the remembered set (old -> young edges only).
        let rem_len = self.remembered_set.len();
        for i in 0..rem_len {
            let old_ref = self.remembered_set[i];
            let children_opt = self.get_object(old_ref).and_then(|o| {
                if o.generation == Generation::Tenured {
                    Some(o.children.clone())
                } else {
                    None
                }
            });
            if let Some(children) = children_opt {
                self.stats.remembered_set_scans += 1;
                for child in children {
                    if self.mark_nursery_survivor(child) {
                        worklist.push(child);
                    }
                }
            }
        }

        // 4. Transitive scavenge strictly within the nursery.
        while let Some(r) = worklist.pop() {
            let children = match self.get_object(r) {
                Some(o) => o.children.clone(),
                None => continue,
            };
            for child in children {
                if self.mark_nursery_survivor(child) {
                    worklist.push(child);
                }
            }
        }

        // 5. Evacuate survivors (copy to `to_space` or promote to `Tenured`)
        //    and reclaim dead nursery objects.
        let mut new_bump: usize = 0;
        let mut new_nursery_refs: Vec<GcRef> = Vec::new();
        let old_nursery_refs = core::mem::take(&mut self.nursery_refs);
        let tenure_threshold = self.config.tenure_threshold;
        let in_major_marking = self.major_phase == MajorPhase::Marking;

        for r in old_nursery_refs {
            let Some(slot) = self.slots.get_mut(r.index as usize) else {
                continue;
            };
            if slot.epoch != r.epoch {
                continue;
            }
            let Some(obj) = slot.object.as_mut() else {
                continue;
            };
            if obj.generation != Generation::Nursery {
                continue;
            }

            if obj.scavenge_marked {
                obj.scavenge_marked = false;
                obj.age = obj.age.saturating_add(1);

                let (src_offset, src_len) = match obj.payload {
                    PayloadStorage::Nursery { offset, len } => (offset, len),
                    PayloadStorage::Tenured(_) => continue,
                };

                if obj.age >= tenure_threshold {
                    // Promote to Tenured old generation.
                    let mut tenured_bytes = vec![0u8; src_len];
                    if src_len > 0 {
                        tenured_bytes
                            .copy_from_slice(&self.from_space[src_offset..src_offset + src_len]);
                    }
                    obj.generation = Generation::Tenured;
                    obj.payload = PayloadStorage::Tenured(tenured_bytes);
                    if in_major_marking && obj.color == GcColor::White {
                        obj.color = GcColor::Gray;
                        self.gray_stack.push(r);
                    }
                    self.tenured_count += 1;
                    self.stats.objects_promoted += 1;
                    self.stats.bytes_promoted += obj.size_bytes as u64;
                } else {
                    // Copy survivor into `to_space` bump arena.
                    let aligned = obj.size_bytes;
                    if new_bump + aligned <= self.to_space.len() {
                        if src_len > 0 {
                            self.to_space[new_bump..new_bump + src_len].copy_from_slice(
                                &self.from_space[src_offset..src_offset + src_len],
                            );
                        }
                        obj.payload = PayloadStorage::Nursery {
                            offset: new_bump,
                            len: src_len,
                        };
                        new_bump += aligned;
                        new_nursery_refs.push(r);
                    } else {
                        // Fallback if to_space is full: promote immediately.
                        let mut tenured_bytes = vec![0u8; src_len];
                        if src_len > 0 {
                            tenured_bytes
                                .copy_from_slice(&self.from_space[src_offset..src_offset + src_len]);
                        }
                        obj.generation = Generation::Tenured;
                        obj.payload = PayloadStorage::Tenured(tenured_bytes);
                        self.tenured_count += 1;
                        self.stats.objects_promoted += 1;
                        self.stats.bytes_promoted += obj.size_bytes as u64;
                    }
                }
            } else {
                // Dead nursery object: reclaim slot and record stats.
                let reclaimed = obj.size_bytes as u64;
                slot.object = None;
                slot.epoch = slot.epoch.wrapping_add(1).max(1);
                self.free_slots.push(r.index);
                self.stats.objects_reclaimed += 1;
                self.stats.bytes_reclaimed += reclaimed;
            }
        }

        // Swap semi-spaces and reset bump pointer to the evacuated watermark.
        core::mem::swap(&mut self.from_space, &mut self.to_space);
        self.bump_ptr = new_bump;
        self.nursery_refs = new_nursery_refs;

        // 6. Check newly promoted objects that may still point into the nursery,
        //    and prune remembered_set entries that no longer reference any nursery object.
        self.refresh_remembered_set();

        self.stats.minor_collections += 1;
    }

    fn mark_nursery_survivor(&mut self, r: GcRef) -> bool {
        let Some(obj) = self.get_object_mut(r) else {
            return false;
        };
        if obj.generation == Generation::Nursery && !obj.scavenge_marked {
            obj.scavenge_marked = true;
            true
        } else {
            false
        }
    }

    /// Reconciles the remembered set after a minor GC:
    /// - Retains existing remembered tenured objects only if they still point to a
    ///   live nursery object.
    /// - Adds any newly promoted tenured object that points to a remaining nursery
    ///   object (only inspects objects if any nursery objects remain).
    fn refresh_remembered_set(&mut self) {
        let old_rem = core::mem::take(&mut self.remembered_set);
        for old_ref in old_rem {
            let has_nursery_child = self.object_has_nursery_child(old_ref);
            if has_nursery_child {
                self.remembered_set.push(old_ref);
            } else if let Some(obj) = self.get_object_mut(old_ref) {
                obj.in_remembered_set = false;
            }
        }

        // If any nursery objects survived and some objects were promoted in this cycle,
        // ensure any tenured object pointing into nursery via promotion is remembered.
        if !self.nursery_refs.is_empty() {
            for idx in 0..self.slots.len() {
                let epoch = self.slots[idx].epoch;
                let needs_check = match self.slots[idx].object.as_ref() {
                    Some(o) => {
                        o.generation == Generation::Tenured
                            && !o.in_remembered_set
                            && !o.children.is_empty()
                    }
                    None => false,
                };
                if needs_check {
                    let r = GcRef {
                        index: idx as u32,
                        epoch,
                    };
                    if self.object_has_nursery_child(r) {
                        if let Some(obj) = self.slots[idx].object.as_mut() {
                            obj.in_remembered_set = true;
                        }
                        self.remembered_set.push(r);
                    }
                }
            }
        }
    }

    fn object_has_nursery_child(&self, parent: GcRef) -> bool {
        let Some(obj) = self.get_object(parent) else {
            return false;
        };
        if obj.generation != Generation::Tenured {
            return false;
        }
        obj.children.iter().any(|&c| {
            self.get_object(c)
                .map_or(false, |child| child.generation == Generation::Nursery)
        })
    }

    /// Starts an incremental tri-color Mark-Sweep major GC cycle using registered roots.
    ///
    /// If a major GC cycle is already in progress, this is a no-op.
    pub fn start_major_gc(&mut self) {
        self.start_major_gc_with_roots(&[]);
    }

    /// Starts an incremental tri-color Mark-Sweep major GC cycle using registered roots
    /// plus `extra_roots`.
    pub fn start_major_gc_with_roots(&mut self, extra_roots: &[GcRef]) {
        if self.major_phase != MajorPhase::Idle {
            return;
        }

        // Reset all live objects to White.
        for slot in &mut self.slots {
            if let Some(obj) = slot.object.as_mut() {
                obj.color = GcColor::White;
            }
        }
        self.gray_stack.clear();
        self.sweep_cursor = 0;

        // Shade roots Gray.
        for i in 0..self.roots.len() {
            let r = self.roots[i];
            self.shade_gray(r);
        }
        for &r in extra_roots {
            self.shade_gray(r);
        }

        self.major_phase = MajorPhase::Marking;
    }

    fn shade_gray(&mut self, r: GcRef) {
        if let Some(obj) = self.get_object_mut(r) {
            if obj.color == GcColor::White {
                obj.color = GcColor::Gray;
                self.gray_stack.push(r);
            }
        }
    }

    /// Performs up to `work_budget` marking steps in the incremental major GC.
    ///
    /// Each unit of work pops one `Gray` object, shades its `White` children `Gray`,
    /// and transitions the object to `Black`.
    ///
    /// Returns `true` when marking is complete (transitioning to [`MajorPhase::Sweeping`]),
    /// or if the heap is not currently in [`MajorPhase::Marking`].
    pub fn step_mark(&mut self, work_budget: usize) -> bool {
        if self.major_phase != MajorPhase::Marking {
            return true;
        }

        let mut work_done: usize = 0;
        while work_done < work_budget {
            let Some(r) = self.gray_stack.pop() else {
                break;
            };
            let children = match self.get_object_mut(r) {
                Some(obj) if obj.color == GcColor::Gray => {
                    obj.color = GcColor::Black;
                    obj.children.clone()
                }
                _ => continue,
            };
            for child in children {
                self.shade_gray(child);
            }
            work_done += 1;
        }

        if work_done > 0 {
            self.stats.mark_steps += 1;
            if (work_done as u64) > self.stats.max_step_work {
                self.stats.max_step_work = work_done as u64;
            }
        }

        if self.gray_stack.is_empty() {
            self.major_phase = MajorPhase::Sweeping;
            self.sweep_cursor = 0;
            true
        } else {
            false
        }
    }

    /// Performs up to `work_budget` sweep steps in the incremental major GC.
    ///
    /// Each unit of work inspects one heap slot: `White` objects are reclaimed (both
    /// tenured cycles and unreachable nursery objects), while `Black` objects survive
    /// and are reset to `White` for the next cycle.
    ///
    /// Returns `true` when sweeping is complete (transitioning back to
    /// [`MajorPhase::Idle`] and incrementing `stats.major_collections`), or if the
    /// heap is not currently in [`MajorPhase::Sweeping`].
    pub fn step_sweep(&mut self, work_budget: usize) -> bool {
        if self.major_phase != MajorPhase::Sweeping {
            return true;
        }

        let mut work_done: usize = 0;
        let total_slots = self.slots.len();

        while work_done < work_budget && self.sweep_cursor < total_slots {
            let idx = self.sweep_cursor;
            self.sweep_cursor += 1;
            work_done += 1;

            let slot = &mut self.slots[idx];
            if let Some(obj) = slot.object.as_mut() {
                match obj.color {
                    GcColor::White => {
                        let reclaimed = obj.size_bytes as u64;
                        if obj.generation == Generation::Tenured {
                            self.tenured_count = self.tenured_count.saturating_sub(1);
                        }
                        slot.object = None;
                        slot.epoch = slot.epoch.wrapping_add(1).max(1);
                        self.free_slots.push(idx as u32);
                        self.stats.objects_reclaimed += 1;
                        self.stats.bytes_reclaimed += reclaimed;
                    }
                    GcColor::Black | GcColor::Gray => {
                        obj.color = GcColor::White;
                    }
                }
            }
        }

        if work_done > 0 {
            self.stats.sweep_steps += 1;
            if (work_done as u64) > self.stats.max_step_work {
                self.stats.max_step_work = work_done as u64;
            }
        }

        if self.sweep_cursor >= total_slots {
            self.finish_major_sweep();
            true
        } else {
            false
        }
    }

    fn finish_major_sweep(&mut self) {
        // Prune dead refs from nursery_refs, roots, and remembered_set.
        let mut live_nursery = Vec::with_capacity(self.nursery_refs.len());
        for i in 0..self.nursery_refs.len() {
            let r = self.nursery_refs[i];
            if let Some(obj) = self.get_object(r) {
                if obj.generation == Generation::Nursery {
                    live_nursery.push(r);
                }
            }
        }
        self.nursery_refs = live_nursery;
        if self.nursery_refs.is_empty() {
            self.bump_ptr = 0;
        }

        let mut live_roots = Vec::with_capacity(self.roots.len());
        for i in 0..self.roots.len() {
            let r = self.roots[i];
            if self.is_alive(r) {
                live_roots.push(r);
            }
        }
        self.roots = live_roots;

        self.refresh_remembered_set();

        self.major_phase = MajorPhase::Idle;
        self.sweep_cursor = 0;
        self.stats.major_collections += 1;
    }

    /// Advances an active incremental major GC cycle by up to `work_budget` work units.
    ///
    /// Returns `true` when the major GC cycle is [`MajorPhase::Idle`] (finished).
    pub fn step_major_gc(&mut self, work_budget: usize) -> bool {
        match self.major_phase {
            MajorPhase::Idle => true,
            MajorPhase::Marking => {
                self.step_mark(work_budget);
                false
            }
            MajorPhase::Sweeping => self.step_sweep(work_budget),
        }
    }

    /// Runs a complete major GC cycle to completion (useful for explicit GC or tests).
    pub fn run_major_gc(&mut self) {
        if self.major_phase == MajorPhase::Idle {
            self.start_major_gc();
        }
        let budget = self.slots.len().max(64);
        while self.major_phase == MajorPhase::Marking {
            self.step_mark(budget);
        }
        while self.major_phase == MajorPhase::Sweeping {
            self.step_sweep(budget);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nursery_bump_allocation_and_minor_gc_reclamation() {
        let mut heap = GenGcHeap::with_config(GcConfig {
            nursery_capacity_bytes: 1024,
            tenure_threshold: 2,
            large_object_threshold: 512,
        });

        let root = heap.alloc(b"root-payload");
        heap.add_root(root);

        // Allocate ephemeral garbage in the nursery.
        let mut dead_refs = Vec::new();
        for i in 0u8..10 {
            dead_refs.push(heap.alloc(&[i; 32]));
        }
        assert_eq!(heap.nursery_object_count(), 11);
        assert!(heap.nursery_used_bytes() >= 11 * 16);

        heap.minor_gc();

        assert!(heap.is_alive(root));
        assert_eq!(heap.payload(root), Some(b"root-payload".as_slice()));
        assert_eq!(heap.generation(root), Some(Generation::Nursery));
        assert_eq!(heap.age(root), Some(1));
        for dead in dead_refs {
            assert!(!heap.is_alive(dead));
        }

        assert_eq!(heap.nursery_object_count(), 1);
        assert_eq!(heap.stats().minor_collections, 1);
        assert_eq!(heap.stats().objects_reclaimed, 10);
        assert_eq!(heap.stats().bytes_reclaimed, 10 * 32);
    }

    #[test]
    fn survivor_promotion_to_tenured_preserves_handles_and_payload() {
        let mut heap = GenGcHeap::with_config(GcConfig {
            nursery_capacity_bytes: 2048,
            tenure_threshold: 3,
            large_object_threshold: 1024,
        });

        let obj = heap.alloc_with_tag(42, b"survive-three-cycles");
        heap.add_root(obj);

        heap.minor_gc();
        assert_eq!(heap.generation(obj), Some(Generation::Nursery));
        assert_eq!(heap.age(obj), Some(1));

        heap.minor_gc();
        assert_eq!(heap.generation(obj), Some(Generation::Nursery));
        assert_eq!(heap.age(obj), Some(2));

        // Third survival promotes to Tenured.
        heap.minor_gc();
        assert_eq!(heap.generation(obj), Some(Generation::Tenured));
        assert_eq!(heap.age(obj), Some(3));
        assert_eq!(heap.tag(obj), Some(42));
        assert_eq!(heap.payload(obj), Some(b"survive-three-cycles".as_slice()));
        assert_eq!(heap.nursery_object_count(), 0);
        assert_eq!(heap.tenured_object_count(), 1);
        assert_eq!(heap.nursery_used_bytes(), 0);
        assert_eq!(heap.stats().objects_promoted, 1);
        assert!(heap.stats().bytes_promoted >= 24);
    }

    #[test]
    fn write_barrier_remembered_set_preserves_young_from_old_without_full_scan() {
        let mut heap = GenGcHeap::with_config(GcConfig {
            nursery_capacity_bytes: 4096,
            tenure_threshold: 1,
            large_object_threshold: 2048,
        });

        // Create 50 tenured objects (none pointing to nursery) plus 1 tenured parent.
        let mut quiet_old = Vec::new();
        for _ in 0..50 {
            let o = heap.alloc(b"old");
            heap.add_root(o);
            quiet_old.push(o);
        }
        let parent = heap.alloc(b"tenured-parent");
        heap.add_root(parent);

        // Promote all 51 objects to Tenured (tenure_threshold = 1).
        heap.minor_gc();
        assert_eq!(heap.tenured_object_count(), 51);
        assert_eq!(heap.remembered_set_len(), 0);

        // Allocate a young child (NOT a direct root) and link parent -> child.
        let young_child = heap.alloc(b"young-child");
        let young_grandchild = heap.alloc(b"young-grandchild");
        let unreachable_young = heap.alloc(b"garbage");
        assert!(heap.add_edge(young_child, young_grandchild));
        assert!(heap.add_edge(parent, young_child));

        assert_eq!(heap.remembered_set_len(), 1);
        assert_eq!(heap.stats().write_barriers_triggered, 1);

        let scans_before = heap.stats().remembered_set_scans;
        heap.minor_gc();

        // Only the 1 remembered tenured object was scanned, NOT all 51 tenured objects!
        assert_eq!(heap.stats().remembered_set_scans - scans_before, 1);
        // Both young_child and transitive young_grandchild survived (and were promoted).
        assert!(heap.is_alive(young_child));
        assert!(heap.is_alive(young_grandchild));
        assert_eq!(heap.payload(young_child), Some(b"young-child".as_slice()));
        assert_eq!(
            heap.payload(young_grandchild),
            Some(b"young-grandchild".as_slice())
        );
        // Unreachable young object was reclaimed.
        assert!(!heap.is_alive(unreachable_young));
        // Once promoted, remembered_set is automatically pruned back to 0.
        assert_eq!(heap.remembered_set_len(), 0);
        // Keep quiet_old alive check.
        assert!(quiet_old.iter().all(|&r| heap.is_alive(r)));
    }

    #[test]
    fn incremental_tricolor_mark_sweep_reclaims_tenured_cycles_within_budget() {
        let mut heap = GenGcHeap::with_config(GcConfig {
            nursery_capacity_bytes: 4096,
            tenure_threshold: 1,
            large_object_threshold: 2048,
        });

        // Build a rooted chain of 6 objects.
        let root = heap.alloc_sized(1, 64);
        heap.add_root(root);
        let mut prev = root;
        let mut rooted_chain = vec![root];
        for _ in 0..5 {
            let next = heap.alloc_sized(1, 64);
            heap.add_edge(prev, next);
            rooted_chain.push(next);
            prev = next;
        }

        // Build an unreachable tenured cycle: A -> B -> C -> A.
        let a = heap.alloc_sized(2, 128);
        let b = heap.alloc_sized(2, 128);
        let c = heap.alloc_sized(2, 128);
        heap.add_edge(a, b);
        heap.add_edge(b, c);
        heap.add_edge(c, a);

        // Temporarily root `a` so the cycle promotes to Tenured, then unroot it.
        heap.add_root(a);
        heap.minor_gc();
        assert_eq!(heap.generation(a), Some(Generation::Tenured));
        assert_eq!(heap.generation(b), Some(Generation::Tenured));
        assert_eq!(heap.generation(c), Some(Generation::Tenured));
        heap.remove_root(a);

        // Start incremental major GC with a strict work budget of 2 per frame.
        heap.start_major_gc();
        assert_eq!(heap.major_phase(), MajorPhase::Marking);

        let mut mark_frames = 0;
        while !heap.step_mark(2) {
            mark_frames += 1;
            assert_eq!(heap.major_phase(), MajorPhase::Marking);
        }
        assert!(mark_frames >= 2, "marking must span multiple budgeted frames");
        assert_eq!(heap.major_phase(), MajorPhase::Sweeping);

        let mut sweep_frames = 0;
        while !heap.step_sweep(2) {
            sweep_frames += 1;
            assert_eq!(heap.major_phase(), MajorPhase::Sweeping);
        }
        assert!(sweep_frames >= 3, "sweeping must span multiple budgeted frames");
        assert_eq!(heap.major_phase(), MajorPhase::Idle);

        // Verify cycle was reclaimed and rooted chain survived.
        assert!(!heap.is_alive(a));
        assert!(!heap.is_alive(b));
        assert!(!heap.is_alive(c));
        for r in rooted_chain {
            assert!(heap.is_alive(r));
        }

        let stats = heap.stats();
        assert_eq!(stats.major_collections, 1);
        assert_eq!(stats.max_step_work, 2);
        assert_eq!(stats.objects_reclaimed, 3);
        assert_eq!(stats.bytes_reclaimed, 3 * 128);
    }

    #[test]
    fn incremental_dijkstra_write_barrier_protects_new_black_to_white_edge() {
        let mut heap = GenGcHeap::with_config(GcConfig {
            nursery_capacity_bytes: 4096,
            tenure_threshold: 1,
            large_object_threshold: 2048,
        });

        let root = heap.alloc(b"root");
        let mid = heap.alloc(b"mid");
        let leaf = heap.alloc(b"leaf");
        heap.add_root(root);
        heap.add_edge(root, mid);
        heap.add_edge(mid, leaf);
        heap.minor_gc(); // Promote all three to Tenured.

        // Start major GC and step 1 unit so `root` turns Black and `mid` is Gray.
        heap.start_major_gc();
        assert!(!heap.step_mark(1));
        assert_eq!(heap.color(root), Some(GcColor::Black));
        assert_eq!(heap.color(mid), Some(GcColor::Gray));
        assert_eq!(heap.color(leaf), Some(GcColor::White));

        // Mutator moves `leaf` directly under `root` (Black -> White) and removes `mid -> leaf`.
        // Without a tri-color write barrier, `leaf` would stay White and be erroneously swept!
        heap.remove_edge(mid, leaf);
        heap.add_edge(root, leaf);
        assert_eq!(heap.color(leaf), Some(GcColor::Gray));

        // Finish marking and sweeping.
        while !heap.step_major_gc(2) {}

        assert!(heap.is_alive(root));
        assert!(heap.is_alive(mid));
        assert!(heap.is_alive(leaf));
        assert_eq!(heap.payload(leaf), Some(b"leaf".as_slice()));
    }

    #[test]
    fn root_added_during_incremental_major_gc_survives_with_its_children() {
        // Added while marking: shaded and traced.
        let mut heap = GenGcHeap::new();
        let anchor = heap.alloc(b"anchor");
        heap.add_root(anchor);
        let parent = heap.alloc(b"parent");
        let child = heap.alloc(b"child");
        assert!(heap.add_edge(parent, child));
        let garbage = heap.alloc(b"garbage");
        heap.start_major_gc();
        assert_eq!(heap.major_phase(), MajorPhase::Marking);
        heap.add_root(parent);
        while !heap.step_mark(1) {}
        while !heap.step_sweep(1) {}
        assert!(heap.is_alive(parent));
        assert!(heap.is_alive(child));
        assert!(!heap.is_alive(garbage));

        // Added after marking finished, before the sweeper reaches it.
        let mut heap = GenGcHeap::new();
        let parent = heap.alloc(b"parent");
        let child = heap.alloc(b"child");
        assert!(heap.add_edge(parent, child));
        let garbage = heap.alloc(b"garbage");
        heap.start_major_gc();
        while !heap.step_mark(16) {}
        assert_eq!(heap.major_phase(), MajorPhase::Sweeping);
        heap.add_root(parent);
        while !heap.step_sweep(1) {}
        assert!(heap.is_alive(parent));
        assert!(heap.is_alive(child));
        assert!(!heap.is_alive(garbage));
        // The next cycle keeps them through the root as usual.
        heap.run_major_gc();
        assert!(heap.is_alive(parent) && heap.is_alive(child));
    }
}
