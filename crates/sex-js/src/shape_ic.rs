// SPDX-License-Identifier: GPL-3.0-only
//! V8-style hidden-class shapes and inline caches (ICs) for O(1) property access.
//!
//! Objects that add properties in the same order share a single [`ShapeId`] via a
//! deterministic shape-transition tree in [`ShapeTable`]. Hot property loads and
//! stores (such as Three.js `mesh.position.x` or `matrix.elements`, or React fiber
//! field reads) cache `(shape_id -> slot_idx)` in a [`PropertyIc`], turning dynamic
//! hash lookups into a single integer shape guard + direct slot array index with
//! **zero heap allocations on cache hit**.
//!
//! State machine for [`PropertyIc`]:
//! `Uninitialized` -> `Monomorphic` -> `Polymorphic` (up to 4 shapes) -> `Megamorphic`.

use alloc::vec::Vec;

/// Identifier of a hidden class (shape) in a [`ShapeTable`].
pub type ShapeId = u32;

/// Direct index into an object's dense property slot storage.
pub type SlotIdx = u16;

/// The root (empty) shape shared by all newly constructed objects.
pub const ROOT_SHAPE_ID: ShapeId = 0;

/// Sentinel shape id marking an empty entry in a [`PropertyIc::Polymorphic`] cache.
pub const INVALID_SHAPE: ShapeId = u32::MAX;

/// Maximum number of distinct shapes tracked inline before transitioning to megamorphic.
pub const POLY_IC_CAP: usize = 4;

/// Deterministic 64-bit FNV-1a hash for property names (compile-time usable).
#[inline]
pub const fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut i = 0;
    while i < bytes.len() {
        hash ^= bytes[i] as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        i += 1;
    }
    hash
}

#[derive(Clone, Debug)]
struct ShapeNode {
    parent: ShapeId,
    key_hash: u64,
    slot: SlotIdx,
    prop_count: u16,
    /// Deterministic outgoing transitions `(key_hash, child_shape_id)`.
    transitions: Vec<(u64, ShapeId)>,
}

/// Arena-backed hidden-class transition tree.
///
/// Shape `0` ([`ROOT_SHAPE_ID`]) is always the empty root shape. Adding property
/// `key_hash` to `shape_id` follows an existing transition if one was already
/// created, or allocates a new child shape with `slot = parent.prop_count`.
#[derive(Clone, Debug)]
pub struct ShapeTable {
    shapes: Vec<ShapeNode>,
}

impl Default for ShapeTable {
    fn default() -> Self {
        Self::new()
    }
}

impl ShapeTable {
    /// Creates a new shape table containing only the empty root shape (`0`).
    pub fn new() -> Self {
        let mut shapes = Vec::with_capacity(64);
        shapes.push(ShapeNode {
            parent: INVALID_SHAPE,
            key_hash: 0,
            slot: 0,
            prop_count: 0,
            transitions: Vec::new(),
        });
        Self { shapes }
    }

    /// Returns the empty root shape id (`0`).
    #[inline]
    pub const fn root(&self) -> ShapeId {
        ROOT_SHAPE_ID
    }

    /// Total number of shapes allocated in the transition tree (including root).
    #[inline]
    pub fn shape_count(&self) -> usize {
        self.shapes.len()
    }

    /// Number of own properties defined on `shape_id`.
    #[inline]
    pub fn prop_count(&self, shape_id: ShapeId) -> usize {
        self.shapes
            .get(shape_id as usize)
            .map_or(0, |n| n.prop_count as usize)
    }

    /// Returns the parent shape of `shape_id`, or `None` for the root/invalid shape.
    #[inline]
    pub fn parent(&self, shape_id: ShapeId) -> Option<ShapeId> {
        let node = self.shapes.get(shape_id as usize)?;
        if node.parent == INVALID_SHAPE {
            None
        } else {
            Some(node.parent)
        }
    }

    /// Number of outgoing transitions from `shape_id`.
    #[inline]
    pub fn transition_count(&self, shape_id: ShapeId) -> usize {
        self.shapes
            .get(shape_id as usize)
            .map_or(0, |n| n.transitions.len())
    }

    /// Slow-path slot lookup walking the shape's ancestor chain. Zero-alloc.
    #[inline]
    pub fn lookup_slot(&self, mut shape_id: ShapeId, key_hash: u64) -> Option<SlotIdx> {
        while shape_id != ROOT_SHAPE_ID && shape_id != INVALID_SHAPE {
            let node = self.shapes.get(shape_id as usize)?;
            if node.key_hash == key_hash {
                return Some(node.slot);
            }
            shape_id = node.parent;
        }
        None
    }

    /// Fallible version of [`ShapeTable::add_property`].
    ///
    /// Returns `None` if `shape_id` is invalid, if the shape table exceeds
    /// `u32::MAX - 1` shapes, or if an object exceeds `u16::MAX` properties.
    pub fn try_add_property(&mut self, shape_id: ShapeId, key_hash: u64) -> Option<(ShapeId, SlotIdx)> {
        let idx = shape_id as usize;
        if idx >= self.shapes.len() {
            return None;
        }

        // If the property already exists on this shape, keep the shape and return its slot.
        if let Some(existing_slot) = self.lookup_slot(shape_id, key_hash) {
            return Some((shape_id, existing_slot));
        }

        // Follow existing deterministic transition if present.
        if let Some(&(_, child_id)) = self.shapes[idx]
            .transitions
            .iter()
            .find(|&&(k, _)| k == key_hash)
        {
            let slot = self.shapes[child_id as usize].slot;
            return Some((child_id, slot));
        }

        // Allocate a new child shape.
        let new_id_usize = self.shapes.len();
        if new_id_usize >= INVALID_SHAPE as usize {
            return None;
        }
        let parent_props = self.shapes[idx].prop_count;
        let next_props = parent_props.checked_add(1)?;
        let new_id = new_id_usize as ShapeId;
        let slot = parent_props;

        self.shapes.push(ShapeNode {
            parent: shape_id,
            key_hash,
            slot,
            prop_count: next_props,
            transitions: Vec::new(),
        });
        self.shapes[idx].transitions.push((key_hash, new_id));

        Some((new_id, slot))
    }

    /// Transitions `shape_id` by adding property `key_hash`, returning
    /// `(new_shape_id, slot_idx)`.
    ///
    /// Reuses an existing transition if one already exists from `shape_id` for
    /// `key_hash`. If `key_hash` is already present on `shape_id`, returns
    /// `(shape_id, existing_slot)`.
    pub fn add_property(&mut self, shape_id: ShapeId, key_hash: u64) -> (ShapeId, SlotIdx) {
        self.try_add_property(shape_id, key_hash)
            .expect("ShapeTable::add_property: invalid shape_id or capacity overflow")
    }
}

/// Per-callsite inline cache for property lookups.
///
/// Completely stack-allocated, `Copy`, and zero-allocation on both hits and
/// state transitions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PropertyIc {
    /// Callsite has not observed any shape yet.
    Uninitialized,
    /// Callsite has observed a single shape (fastest path: 1 integer compare).
    Monomorphic { shape_id: ShapeId, slot: SlotIdx },
    /// Callsite has observed 2..=4 shapes (unrolled 4-way shape check).
    Polymorphic([(ShapeId, SlotIdx); POLY_IC_CAP]),
    /// Callsite has observed >4 shapes; falls back to [`ShapeTable::lookup_slot`].
    Megamorphic,
}

impl Default for PropertyIc {
    fn default() -> Self {
        Self::Uninitialized
    }
}

impl PropertyIc {
    /// Creates an uninitialized inline cache.
    #[inline]
    pub const fn new() -> Self {
        Self::Uninitialized
    }

    /// Zero-alloc O(1) fast-path lookup. Returns `Some(slot)` on IC hit, `None` on miss.
    #[inline(always)]
    pub fn lookup_fast(&self, shape_id: ShapeId) -> Option<SlotIdx> {
        match *self {
            Self::Monomorphic { shape_id: s, slot } => {
                if s == shape_id {
                    Some(slot)
                } else {
                    None
                }
            }
            Self::Polymorphic(entries) => {
                if entries[0].0 == shape_id {
                    return Some(entries[0].1);
                }
                if entries[1].0 == shape_id {
                    return Some(entries[1].1);
                }
                if entries[2].0 == shape_id {
                    return Some(entries[2].1);
                }
                if entries[3].0 == shape_id {
                    return Some(entries[3].1);
                }
                None
            }
            Self::Uninitialized | Self::Megamorphic => None,
        }
    }

    /// Looks up `key_hash` on `shape_id`, updating the inline cache on a miss.
    ///
    /// Performs zero heap allocations on both hits and misses.
    #[inline]
    pub fn get_or_update(
        &mut self,
        table: &ShapeTable,
        shape_id: ShapeId,
        key_hash: u64,
    ) -> Option<SlotIdx> {
        if let Some(slot) = self.lookup_fast(shape_id) {
            return Some(slot);
        }
        self.miss_slow(table, shape_id, key_hash)
    }

    #[cold]
    #[inline(never)]
    fn miss_slow(
        &mut self,
        table: &ShapeTable,
        shape_id: ShapeId,
        key_hash: u64,
    ) -> Option<SlotIdx> {
        let slot = table.lookup_slot(shape_id, key_hash)?;
        match *self {
            Self::Uninitialized => {
                *self = Self::Monomorphic { shape_id, slot };
            }
            Self::Monomorphic {
                shape_id: s0,
                slot: sl0,
            } => {
                *self = Self::Polymorphic([
                    (s0, sl0),
                    (shape_id, slot),
                    (INVALID_SHAPE, 0),
                    (INVALID_SHAPE, 0),
                ]);
            }
            Self::Polymorphic(ref mut entries) => {
                let mut inserted = false;
                for entry in entries.iter_mut() {
                    if entry.0 == INVALID_SHAPE {
                        *entry = (shape_id, slot);
                        inserted = true;
                        break;
                    }
                }
                if !inserted {
                    *self = Self::Megamorphic;
                }
            }
            Self::Megamorphic => {}
        }
        Some(slot)
    }

    /// Resets the inline cache back to [`PropertyIc::Uninitialized`].
    #[inline]
    pub fn reset(&mut self) {
        *self = Self::Uninitialized;
    }

    #[inline]
    pub const fn is_uninitialized(&self) -> bool {
        matches!(self, Self::Uninitialized)
    }

    #[inline]
    pub const fn is_monomorphic(&self) -> bool {
        matches!(self, Self::Monomorphic { .. })
    }

    #[inline]
    pub const fn is_polymorphic(&self) -> bool {
        matches!(self, Self::Polymorphic(_))
    }

    #[inline]
    pub const fn is_megamorphic(&self) -> bool {
        matches!(self, Self::Megamorphic)
    }
}

/// Lightweight hidden-class object backed by dense slot storage for O(1) indexed access.
#[derive(Clone, Debug)]
pub struct SlotObject<T> {
    shape: ShapeId,
    slots: Vec<T>,
}

impl<T> Default for SlotObject<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> SlotObject<T> {
    /// Creates an empty object at [`ROOT_SHAPE_ID`].
    #[inline]
    pub fn new() -> Self {
        Self {
            shape: ROOT_SHAPE_ID,
            slots: Vec::new(),
        }
    }

    /// Creates an empty object with preallocated slot capacity.
    #[inline]
    pub fn with_capacity(cap: usize) -> Self {
        Self {
            shape: ROOT_SHAPE_ID,
            slots: Vec::with_capacity(cap),
        }
    }

    /// Returns the object's current hidden class [`ShapeId`].
    #[inline(always)]
    pub const fn shape(&self) -> ShapeId {
        self.shape
    }

    /// Number of own properties currently stored in this object.
    #[inline]
    pub fn len(&self) -> usize {
        self.slots.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    /// Sets property `key_hash` to `value`, transitioning the object's shape if needed.
    pub fn set_property(&mut self, table: &mut ShapeTable, key_hash: u64, value: T) -> SlotIdx {
        let (new_shape, slot) = table.add_property(self.shape, key_hash);
        self.shape = new_shape;
        let idx = slot as usize;
        if idx < self.slots.len() {
            self.slots[idx] = value;
        } else {
            debug_assert_eq!(idx, self.slots.len());
            self.slots.push(value);
        }
        slot
    }

    /// Direct O(1) read by slot index.
    #[inline(always)]
    pub fn get_slot(&self, slot: SlotIdx) -> Option<&T> {
        self.slots.get(slot as usize)
    }

    /// Direct O(1) mutable read by slot index.
    #[inline(always)]
    pub fn get_slot_mut(&mut self, slot: SlotIdx) -> Option<&mut T> {
        self.slots.get_mut(slot as usize)
    }

    /// Inline-cached property read: O(1) direct slot indexing on IC hit.
    #[inline(always)]
    pub fn get_cached(
        &self,
        ic: &mut PropertyIc,
        table: &ShapeTable,
        key_hash: u64,
    ) -> Option<&T> {
        let slot = ic.get_or_update(table, self.shape, key_hash)?;
        self.slots.get(slot as usize)
    }

    /// Inline-cached mutable property read: O(1) direct slot indexing on IC hit.
    #[inline(always)]
    pub fn get_cached_mut(
        &mut self,
        ic: &mut PropertyIc,
        table: &ShapeTable,
        key_hash: u64,
    ) -> Option<&mut T> {
        let slot = ic.get_or_update(table, self.shape, key_hash)?;
        self.slots.get_mut(slot as usize)
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use alloc::vec;
    use std::hint::black_box;
    use std::time::Instant;

    #[test]
    fn transition_reuse_and_branching() {
        let mut table = ShapeTable::new();
        assert_eq!(table.root(), ROOT_SHAPE_ID);
        assert_eq!(table.shape_count(), 1);

        let kx = fnv1a_64(b"x");
        let ky = fnv1a_64(b"y");
        let kz = fnv1a_64(b"z");

        // First Vector3: root -> x -> y -> z
        let (s_x1, slot_x1) = table.add_property(ROOT_SHAPE_ID, kx);
        let (s_xy1, slot_y1) = table.add_property(s_x1, ky);
        let (s_xyz1, slot_z1) = table.add_property(s_xy1, kz);
        assert_eq!((slot_x1, slot_y1, slot_z1), (0, 1, 2));
        assert_eq!(table.shape_count(), 4);

        // Second Vector3 in identical order reuses exact same shapes without allocating.
        let (s_x2, slot_x2) = table.add_property(ROOT_SHAPE_ID, kx);
        let (s_xy2, slot_y2) = table.add_property(s_x2, ky);
        let (s_xyz2, slot_z2) = table.add_property(s_xy2, kz);
        assert_eq!((s_x1, s_xy1, s_xyz1), (s_x2, s_xy2, s_xyz2));
        assert_eq!((slot_x2, slot_y2, slot_z2), (0, 1, 2));
        assert_eq!(table.shape_count(), 4);

        // Different insertion order (root -> z -> y -> x) creates a distinct branch.
        let (s_z, sz) = table.add_property(ROOT_SHAPE_ID, kz);
        let (s_zy, sy) = table.add_property(s_z, ky);
        let (s_zyx, sx) = table.add_property(s_zy, kx);
        assert_ne!(s_zyx, s_xyz1);
        assert_eq!((sz, sy, sx), (0, 1, 2));
        assert_eq!(table.shape_count(), 7);
        assert_eq!(table.transition_count(ROOT_SHAPE_ID), 2);
        assert_eq!(table.prop_count(s_xyz1), 3);
        assert_eq!(table.parent(s_xyz1), Some(s_xy1));
        assert_eq!(table.parent(ROOT_SHAPE_ID), None);
    }

    #[test]
    fn idempotent_add_property() {
        let mut table = ShapeTable::new();
        let kx = fnv1a_64(b"x");
        let ky = fnv1a_64(b"y");

        let (s1, slot_x) = table.add_property(ROOT_SHAPE_ID, kx);
        let (s2, slot_y) = table.add_property(s1, ky);
        let count_before = table.shape_count();

        // Re-adding an already-present property keeps the same shape and slot.
        let (s_same, slot_again) = table.add_property(s2, kx);
        assert_eq!(s_same, s2);
        assert_eq!(slot_again, slot_x);
        assert_eq!(slot_y, 1);
        assert_eq!(table.shape_count(), count_before);
    }

    #[test]
    fn ic_monomorphic_polymorphic_megamorphic_lifecycle() {
        let mut table = ShapeTable::new();
        let k_target = fnv1a_64(b"x");

        // Build 5 distinct shapes that all contain "x" at different slots.
        let mut shapes = Vec::new();
        for i in 0u8..5 {
            let mut s = ROOT_SHAPE_ID;
            // Unique prefix property per shape so each shape has a distinct ShapeId.
            let prefix_key = fnv1a_64(&[b'p', i]);
            (s, _) = table.add_property(s, prefix_key);
            if i % 2 == 1 {
                let extra = fnv1a_64(&[b'q', i]);
                (s, _) = table.add_property(s, extra);
            }
            let (s_final, slot_x) = table.add_property(s, k_target);
            shapes.push((s_final, slot_x));
        }

        let mut ic = PropertyIc::new();
        assert!(ic.is_uninitialized());
        assert_eq!(ic.lookup_fast(shapes[0].0), None);

        // 1st shape -> Monomorphic
        assert_eq!(ic.get_or_update(&table, shapes[0].0, k_target), Some(shapes[0].1));
        assert!(ic.is_monomorphic());
        assert_eq!(ic.lookup_fast(shapes[0].0), Some(shapes[0].1));

        // 2nd, 3rd, 4th shapes -> Polymorphic (capacity 4)
        for &(sh, expected_slot) in &shapes[1..4] {
            assert_eq!(ic.get_or_update(&table, sh, k_target), Some(expected_slot));
            assert!(ic.is_polymorphic());
            assert_eq!(ic.lookup_fast(sh), Some(expected_slot));
        }
        // All 4 shapes still hit fast path.
        for &(sh, expected_slot) in &shapes[0..4] {
            assert_eq!(ic.lookup_fast(sh), Some(expected_slot));
        }

        // 5th distinct shape -> Megamorphic
        assert_eq!(ic.get_or_update(&table, shapes[4].0, k_target), Some(shapes[4].1));
        assert!(ic.is_megamorphic());
        assert_eq!(ic.lookup_fast(shapes[4].0), None);
        // Megamorphic still resolves accurately via ShapeTable fallback.
        for &(sh, expected_slot) in &shapes {
            assert_eq!(ic.get_or_update(&table, sh, k_target), Some(expected_slot));
        }

        // Missing property returns None without corrupting IC.
        let k_missing = fnv1a_64(b"doesNotExist");
        assert_eq!(ic.get_or_update(&table, shapes[0].0, k_missing), None);
        assert!(ic.is_megamorphic());

        ic.reset();
        assert!(ic.is_uninitialized());
    }

    #[test]
    fn threejs_mesh_position_and_matrix_elements_hot_loop() {
        const K_X: u64 = fnv1a_64(b"x");
        const K_Y: u64 = fnv1a_64(b"y");
        const K_Z: u64 = fnv1a_64(b"z");
        const K_POS: u64 = fnv1a_64(b"position");
        const K_ELEMENTS: u64 = fnv1a_64(b"elements");

        let mut table = ShapeTable::new();

        // Simulate 64 Three.js Mesh objects with `.position.{x,y,z}` and `.elements` index.
        let mut positions: Vec<SlotObject<f32>> = Vec::with_capacity(64);
        let mut meshes: Vec<SlotObject<usize>> = Vec::with_capacity(64);
        for i in 0..64usize {
            let mut pos = SlotObject::with_capacity(3);
            pos.set_property(&mut table, K_X, i as f32);
            pos.set_property(&mut table, K_Y, (i as f32) * 2.0);
            pos.set_property(&mut table, K_Z, (i as f32) * 3.0);
            positions.push(pos);

            let mut mesh = SlotObject::with_capacity(2);
            mesh.set_property(&mut table, K_POS, i);
            mesh.set_property(&mut table, K_ELEMENTS, i * 16);
            meshes.push(mesh);
        }

        // All meshes share 1 shape, all positions share 1 shape.
        let pos_shape = positions[0].shape();
        let mesh_shape = meshes[0].shape();
        assert!(positions.iter().all(|p| p.shape() == pos_shape));
        assert!(meshes.iter().all(|m| m.shape() == mesh_shape));

        let mut ic_pos = PropertyIc::new();
        let mut ic_x = PropertyIc::new();
        let mut ic_elem = PropertyIc::new();

        let mut sum_x = 0.0f32;
        let mut sum_elem = 0usize;
        for m in &meshes {
            let pos_idx = *m.get_cached(&mut ic_pos, &table, K_POS).unwrap();
            let x = *positions[pos_idx].get_cached(&mut ic_x, &table, K_X).unwrap();
            let elem = *m.get_cached(&mut ic_elem, &table, K_ELEMENTS).unwrap();
            sum_x += x;
            sum_elem += elem;
        }

        assert!(ic_pos.is_monomorphic());
        assert!(ic_x.is_monomorphic());
        assert!(ic_elem.is_monomorphic());
        assert_eq!(sum_x, (0..64).map(|i| i as f32).sum::<f32>());
        assert_eq!(sum_elem, (0..64).map(|i| i * 16).sum::<usize>());
    }

    #[test]
    fn benchmark_ic_hit_latency() {
        let mut table = ShapeTable::new();
        // Build a realistic 16-property object (e.g. Three.js Object3D / React Fiber).
        let keys: Vec<u64> = (0u8..16).map(|i| fnv1a_64(&[b'f', b'i', b'e', b'l', b'd', i])).collect();
        let mut obj = SlotObject::with_capacity(16);
        for (i, &k) in keys.iter().enumerate() {
            obj.set_property(&mut table, k, (i as f64) * 1.5);
        }
        // Look up the earliest-added property (worst case for uncached ancestor walk).
        let target_key = keys[0];
        let mut ic = PropertyIc::new();
        assert_eq!(obj.get_cached(&mut ic, &table, target_key), Some(&0.0));
        assert!(ic.is_monomorphic());

        const ITERS: u32 = 200_000;
        let t0 = Instant::now();
        let mut acc_ic = 0.0f64;
        for _ in 0..ITERS {
            let slot = ic.lookup_fast(black_box(obj.shape())).unwrap();
            acc_ic += *obj.get_slot(slot).unwrap();
        }
        let ic_ns = t0.elapsed().as_nanos();

        let t1 = Instant::now();
        let mut acc_walk = 0.0f64;
        for _ in 0..ITERS {
            let slot = table.lookup_slot(black_box(obj.shape()), black_box(target_key)).unwrap();
            acc_walk += *obj.get_slot(slot).unwrap();
        }
        let walk_ns = t1.elapsed().as_nanos();

        assert_eq!(black_box(acc_ic), black_box(acc_walk));
        // Sanity check: benchmark actually ran and completed cleanly.
        assert!(ic_ns > 0 || walk_ns > 0);
        std::println!(
            "shape_ic bench ({ITERS} iters): mono_ic={:.2} ns/op ({ic_ns} ns), chain_walk={:.2} ns/op ({walk_ns} ns), speedup={:.2}x",
            (ic_ns as f64) / (ITERS as f64),
            (walk_ns as f64) / (ITERS as f64),
            if ic_ns > 0 { (walk_ns as f64) / (ic_ns as f64) } else { 0.0 },
        );
        let _ = vec![ic_ns, walk_ns];
    }
}
