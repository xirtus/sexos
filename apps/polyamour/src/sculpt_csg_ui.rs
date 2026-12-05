// SPDX-License-Identifier: GPL-3.0-only
//! Non-Destructive Subdivision & Boolean CSG Modifier Stack UI Controller.
//!
//! Bridges Polyamour's Catmull-Clark subdivision engine ([`SubdivMesh`]) and
//! BSP-tree Boolean CSG engine ([`CsgSolid`]) into an interactive, non-destructive
//! viewport modifier stack controller ready for Polyamour's HUD and Splicy `SXMG`
//! export pipeline:
//! - Live Catmull-Clark subdivision (`0..=4`), interactive edge-crease weight
//!   slider (`0.0..=5.0`), per-edge crease editing, and control-cage wireframe
//!   overlay toggle.
//! - Live Boolean CSG modifiers (`Union`, `Subtract`, `Intersect`) with
//!   real-time operand primitive switching (`Box`, `Sphere`, `Cylinder`) and
//!   3D transform editing (translation, XYZ Euler rotation, scale).
//! - Full non-destructive stack management: add, remove, reorder, mute/unmute,
//!   apply single or all modifiers, and bounded Undo/Redo history.
//! - Real-time [`ViewportMeshStats`] (vertex/edge/face/quad/triangle/n-gon
//!   counts, signed volume, AABB, Euler characteristic) plus HUD summary and
//!   `SXMG` metadata export helpers.

#![forbid(unsafe_code)]

use std::collections::{HashMap, HashSet};

use sex_3d::math::{Aabb, Quat, Vec3};
use sex_3d::mesh::Mesh;

use crate::boolean_csg::{CsgPolygon, CsgSolid, DEFAULT_EPSILON};
use crate::subdiv_catmull::{canonical_edge, SubdivMesh};

/// Maximum live Catmull-Clark subdivision level supported by the viewport slider.
pub const MAX_SUBDIV_LEVEL: u32 = 4;

/// Minimum interactive edge-crease sharpness weight.
pub const MIN_CREASE_WEIGHT: f32 = 0.0;

/// Maximum interactive edge-crease sharpness weight.
pub const MAX_CREASE_WEIGHT: f32 = 5.0;

/// Default maximum Undo/Redo history snapshots retained by [`ModifierStackUi`].
pub const DEFAULT_MAX_HISTORY: usize = 64;

/// Default spatial weld tolerance when converting [`CsgSolid`] polygons back into
/// an indexed [`SubdivMesh`].
pub const DEFAULT_WELD_TOLERANCE: f32 = 1e-4;

// ---------------------------------------------------------------------------
// CSG Operand & Transform Types
// ---------------------------------------------------------------------------

/// Supported Boolean CSG operations in the modifier stack.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CsgOperation {
    Union,
    Subtract,
    Intersect,
}

impl CsgOperation {
    /// Human-readable label for Polyamour's modifier stack UI.
    pub fn label(self) -> &'static str {
        match self {
            Self::Union => "Union",
            Self::Subtract => "Subtract",
            Self::Intersect => "Intersect",
        }
    }
}

/// Built-in closed primitive shapes usable as live CSG operands.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CsgPrimitiveKind {
    /// Axis-aligned box centered at the operand's local origin.
    Box { half_extents: Vec3 },
    /// UV sphere centered at the operand's local origin.
    Sphere {
        radius: f32,
        slices: u32,
        stacks: u32,
    },
    /// Closed cylinder aligned along the operand's local Y axis (`[-height/2, +height/2]`).
    Cylinder {
        radius: f32,
        height: f32,
        slices: u32,
    },
}

impl CsgPrimitiveKind {
    /// Construct a unit box primitive (`half_extents = [0.5, 0.5, 0.5]`).
    pub fn unit_box() -> Self {
        Self::Box {
            half_extents: Vec3::splat(0.5),
        }
    }

    /// Construct a default UV sphere primitive.
    pub fn default_sphere(radius: f32) -> Self {
        Self::Sphere {
            radius,
            slices: 16,
            stacks: 10,
        }
    }

    /// Construct a default cylinder primitive.
    pub fn default_cylinder(radius: f32, height: f32) -> Self {
        Self::Cylinder {
            radius,
            height,
            slices: 16,
        }
    }

    /// Human-readable primitive type label for the UI dropdown.
    pub fn label(self) -> &'static str {
        match self {
            Self::Box { .. } => "Box",
            Self::Sphere { .. } => "Sphere",
            Self::Cylinder { .. } => "Cylinder",
        }
    }
}

/// 3D TRS transform applied to a [`CsgOperand`] before Boolean evaluation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OperandTransform {
    /// World-space translation offset.
    pub translation: Vec3,
    /// XYZ Euler rotation angles in radians (Blender XYZ order).
    pub rotation_euler: Vec3,
    /// Non-uniform local scale factors.
    pub scale: Vec3,
}

impl Default for OperandTransform {
    fn default() -> Self {
        Self::identity()
    }
}

impl OperandTransform {
    /// Identity transform (no translation, no rotation, unit scale).
    pub const fn identity() -> Self {
        Self {
            translation: Vec3::ZERO,
            rotation_euler: Vec3::ZERO,
            scale: Vec3::ONE,
        }
    }

    /// Return a copy with updated translation.
    pub fn with_translation(mut self, translation: Vec3) -> Self {
        self.translation = translation;
        self
    }

    /// Return a copy with updated XYZ Euler rotation (radians).
    pub fn with_rotation_euler(mut self, rotation_euler: Vec3) -> Self {
        self.rotation_euler = rotation_euler;
        self
    }

    /// Return a copy with updated local scale.
    pub fn with_scale(mut self, scale: Vec3) -> Self {
        self.scale = scale;
        self
    }

    /// Transform a local-space point `p` into world space (scale -> rotate -> translate).
    #[inline]
    pub fn transform_point(&self, p: Vec3) -> Vec3 {
        let scaled = p.mul_elem(self.scale);
        let rot = Quat::from_euler_xyz(
            self.rotation_euler.x,
            self.rotation_euler.y,
            self.rotation_euler.z,
        );
        rot.rotate(scaled) + self.translation
    }

    /// Determinant sign of the scale component (`true` if negative reflection flips winding).
    #[inline]
    fn flips_winding(&self) -> bool {
        (self.scale.x * self.scale.y * self.scale.z) < 0.0
    }
}

/// Live Boolean CSG operand combining a primitive generator and TRS transform.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CsgOperand {
    pub primitive: CsgPrimitiveKind,
    pub transform: OperandTransform,
}

impl CsgOperand {
    /// Create an operand at the origin with identity transform.
    pub fn new(primitive: CsgPrimitiveKind) -> Self {
        Self {
            primitive,
            transform: OperandTransform::identity(),
        }
    }

    /// Create an operand with an explicit transform.
    pub fn with_transform(mut self, transform: OperandTransform) -> Self {
        self.transform = transform;
        self
    }

    /// Materialize this operand as a world-space [`CsgSolid`] with the given BSP epsilon.
    pub fn to_solid(&self, epsilon: f32) -> CsgSolid {
        let eps = epsilon.max(1e-9);
        let local = match self.primitive {
            CsgPrimitiveKind::Box { half_extents } => {
                CsgSolid::box_solid(Vec3::ZERO, half_extents)
            }
            CsgPrimitiveKind::Sphere {
                radius,
                slices,
                stacks,
            } => CsgSolid::sphere_solid(Vec3::ZERO, radius, slices, stacks),
            CsgPrimitiveKind::Cylinder {
                radius,
                height,
                slices,
            } => {
                let half_h = height.abs() * 0.5;
                CsgSolid::cylinder_solid(
                    Vec3::new(0.0, -half_h, 0.0),
                    Vec3::new(0.0, half_h, 0.0),
                    radius,
                    slices,
                )
            }
        };

        let flip = self.transform.flips_winding();
        let mut polygons = Vec::with_capacity(local.polygons.len());
        for poly in &local.polygons {
            let mut verts: Vec<Vec3> = poly
                .vertices
                .iter()
                .map(|&v| self.transform.transform_point(v))
                .collect();
            if flip {
                verts.reverse();
            }
            if let Some(transformed) = CsgPolygon::from_vertices(verts) {
                polygons.push(transformed);
            }
        }
        CsgSolid::from_polygons_with_eps(polygons, eps)
    }
}

// ---------------------------------------------------------------------------
// Modifier Stack Definitions
// ---------------------------------------------------------------------------

/// Non-destructive geometry modifier evaluated in stack order.
#[derive(Clone, Debug, PartialEq)]
pub enum MeshModifier {
    /// Catmull-Clark subdivision surface modifier.
    Subdivision {
        /// Subdivision iterations clamped to `0..=4` ([`MAX_SUBDIV_LEVEL`]).
        level: u32,
        /// Edge crease sharpness weight clamped to `0.0..=5.0`.
        crease_weight: f32,
        /// When `true`, applies `crease_weight` uniformly to every edge before subdividing.
        /// When `false`, preserves the incoming mesh's per-edge creases.
        uniform_crease: bool,
    },
    /// BSP-tree Boolean CSG modifier.
    BooleanCsg {
        /// Boolean set operation (`Union`, `Subtract`, `Intersect`).
        operation: CsgOperation,
        /// Live operand primitive & world-space transform.
        operand: CsgOperand,
        /// BSP plane classification epsilon.
        epsilon: f32,
    },
}

impl MeshModifier {
    /// Construct a Catmull-Clark Subdivision modifier with clamped parameters.
    pub fn subdivision(level: u32, crease_weight: f32, uniform_crease: bool) -> Self {
        Self::Subdivision {
            level: clamp_subdiv_level(level),
            crease_weight: clamp_crease_weight(crease_weight),
            uniform_crease,
        }
    }

    /// Construct a Boolean CSG modifier using [`DEFAULT_EPSILON`].
    pub fn boolean_csg(operation: CsgOperation, operand: CsgOperand) -> Self {
        Self::BooleanCsg {
            operation,
            operand,
            epsilon: DEFAULT_EPSILON,
        }
    }

    /// Evaluate this single modifier on `input`, returning the resulting [`SubdivMesh`].
    pub fn apply_to(&self, input: &SubdivMesh) -> SubdivMesh {
        match *self {
            Self::Subdivision {
                level,
                crease_weight,
                uniform_crease,
            } => {
                let clamped_level = clamp_subdiv_level(level);
                let clamped_weight = clamp_crease_weight(crease_weight);
                let mut working = input.clone();
                if uniform_crease {
                    working.set_all_creases(clamped_weight);
                }
                if clamped_level == 0 {
                    working
                } else {
                    working.subdivide(clamped_level)
                }
            }
            Self::BooleanCsg {
                operation,
                operand,
                epsilon,
            } => {
                let eps = epsilon.max(1e-9);
                let lhs = subdiv_mesh_to_csg_solid(input, eps);
                let rhs = operand.to_solid(eps);
                let result = match operation {
                    CsgOperation::Union => lhs.union(&rhs),
                    CsgOperation::Subtract => lhs.subtract(&rhs),
                    CsgOperation::Intersect => lhs.intersect(&rhs),
                };
                csg_solid_to_subdiv_mesh(&result, DEFAULT_WELD_TOLERANCE)
            }
        }
    }
}

/// Entry in [`ModifierStackUi`]'s ordered modifier list.
#[derive(Clone, Debug, PartialEq)]
pub struct ModifierEntry {
    pub id: u64,
    pub name: String,
    pub muted: bool,
    pub modifier: MeshModifier,
}

// ---------------------------------------------------------------------------
// Mesh Conversion Helpers (SubdivMesh <-> CsgSolid)
// ---------------------------------------------------------------------------

/// Convert a [`SubdivMesh`] into a [`CsgSolid`] for BSP Boolean evaluation.
///
/// Planar faces (such as cube quads) are kept as single convex polygons;
/// non-planar quads/n-gons (such as smooth Catmull-Clark surfaces) are
/// fan-triangulated so every resulting [`CsgPolygon`] is strictly planar.
pub fn subdiv_mesh_to_csg_solid(mesh: &SubdivMesh, epsilon: f32) -> CsgSolid {
    let eps = epsilon.max(1e-9);
    let mut polygons = Vec::with_capacity(mesh.faces.len());
    for face in &mesh.faces {
        if face.len() < 3 {
            continue;
        }
        let verts: Vec<Vec3> = face
            .iter()
            .filter_map(|&idx| mesh.vertices.get(idx as usize).copied())
            .collect();
        if verts.len() < 3 {
            continue;
        }
        if verts.len() == 3 {
            if let Some(poly) = CsgPolygon::from_vertices(verts) {
                polygons.push(poly);
            }
            continue;
        }
        // Check planarity of quad / n-gon before keeping it unsplit.
        if let Some(candidate) = CsgPolygon::from_vertices(verts.clone()) {
            let planar = candidate
                .vertices
                .iter()
                .all(|&v| candidate.plane.signed_distance(v).abs() <= (eps as f64) * 10.0);
            if planar {
                polygons.push(candidate);
                continue;
            }
        }
        // Non-planar polygon -> fan-triangulate into guaranteed-planar triangles.
        let v0 = verts[0];
        for i in 1..(verts.len() - 1) {
            if let Some(tri) = CsgPolygon::from_vertices(vec![v0, verts[i], verts[i + 1]]) {
                polygons.push(tri);
            }
        }
    }
    CsgSolid::from_polygons_with_eps(polygons, eps)
}

/// Convert a [`CsgSolid`] back into an indexed [`SubdivMesh`], welding vertices
/// within `weld_tolerance` so edge adjacency, Euler characteristic, and
/// downstream Catmull-Clark subdivision operate on a connected topology.
pub fn csg_solid_to_subdiv_mesh(solid: &CsgSolid, weld_tolerance: f32) -> SubdivMesh {
    let tol = weld_tolerance.max(1e-7) as f64;
    let inv_tol = 1.0 / tol;
    let mut vertices: Vec<Vec3> = Vec::new();
    let mut grid: HashMap<(i64, i64, i64), u32> = HashMap::new();
    let mut faces: Vec<Vec<u32>> = Vec::with_capacity(solid.polygons.len());

    let mut intern_vertex = |v: Vec3| -> u32 {
        let key = (
            (v.x as f64 * inv_tol).round() as i64,
            (v.y as f64 * inv_tol).round() as i64,
            (v.z as f64 * inv_tol).round() as i64,
        );
        if let Some(&idx) = grid.get(&key) {
            return idx;
        }
        let idx = vertices.len() as u32;
        vertices.push(v);
        grid.insert(key, idx);
        idx
    };

    for poly in &solid.polygons {
        if poly.vertices.len() < 3 {
            continue;
        }
        let mut loop_indices: Vec<u32> = Vec::with_capacity(poly.vertices.len());
        for &v in &poly.vertices {
            let idx = intern_vertex(v);
            if loop_indices.last().copied() != Some(idx) {
                loop_indices.push(idx);
            }
        }
        while loop_indices.len() > 1 && loop_indices.first() == loop_indices.last() {
            loop_indices.pop();
        }
        if loop_indices.len() >= 3 {
            faces.push(loop_indices);
        }
    }

    SubdivMesh::new(vertices, faces)
}

// ---------------------------------------------------------------------------
// Real-Time Viewport Mesh Stats (HUD & Splicy SXMG Ready)
// ---------------------------------------------------------------------------

/// Real-time geometric and topological metrics for Polyamour's viewport HUD
/// and Splicy `SXMG` export metadata.
#[derive(Clone, Debug, PartialEq)]
pub struct ViewportMeshStats {
    pub vertex_count: usize,
    pub edge_count: usize,
    pub face_count: usize,
    pub quad_count: usize,
    /// Total triangles after fan-triangulation of all polygon faces.
    pub triangle_count: usize,
    /// Number of faces with more than 4 vertices.
    pub ngon_count: usize,
    /// Number of open boundary edges (incident to exactly 1 face).
    pub boundary_edge_count: usize,
    /// Signed volume of the evaluated mesh (`> 0` for outward-CCW closed solids).
    pub signed_volume: f64,
    /// World-space axis-aligned bounding box.
    pub aabb: Aabb,
    /// Topological Euler characteristic `χ = V - E + F`.
    pub euler_characteristic: i64,
    /// Count of non-muted modifiers currently evaluated.
    pub active_modifier_count: usize,
    /// Total modifiers in the stack (active + muted).
    pub total_modifier_count: usize,
    /// Whether the control-cage wireframe overlay is enabled.
    pub cage_overlay_visible: bool,
}

impl ViewportMeshStats {
    /// Compute live stats from an evaluated [`SubdivMesh`] and stack metadata.
    pub fn from_mesh(
        mesh: &SubdivMesh,
        active_modifier_count: usize,
        total_modifier_count: usize,
        cage_overlay_visible: bool,
    ) -> Self {
        let mut quad_count = 0usize;
        let mut triangle_count = 0usize;
        let mut ngon_count = 0usize;
        let mut valid_faces = 0usize;

        for face in &mesh.faces {
            let k = face.len();
            if k < 3 {
                continue;
            }
            valid_faces += 1;
            triangle_count += k - 2;
            if k == 4 {
                quad_count += 1;
            } else if k > 4 {
                ngon_count += 1;
            }
        }

        Self {
            vertex_count: mesh.vertices.len(),
            edge_count: mesh.edge_count(),
            face_count: valid_faces,
            quad_count,
            triangle_count,
            ngon_count,
            boundary_edge_count: mesh.boundary_edge_count(),
            signed_volume: mesh.signed_volume(),
            aabb: mesh.aabb(),
            euler_characteristic: mesh.euler_characteristic(),
            active_modifier_count,
            total_modifier_count,
            cage_overlay_visible,
        }
    }

    /// World-space bounding dimensions `(dx, dy, dz)`, or `Vec3::ZERO` if empty.
    pub fn dimensions(&self) -> Vec3 {
        if self.vertex_count == 0
            || !self.aabb.min.x.is_finite()
            || !self.aabb.max.x.is_finite()
        {
            return Vec3::ZERO;
        }
        self.aabb.max - self.aabb.min
    }

    /// Single-line HUD status summary for Polyamour's 3D viewport overlay.
    pub fn hud_summary(&self) -> String {
        format!(
            "Verts: {} | Quads: {} | Tris: {} | Vol: {:.3} | χ: {} | Mods: {}/{} | Cage: {}",
            self.vertex_count,
            self.quad_count,
            self.triangle_count,
            self.signed_volume,
            self.euler_characteristic,
            self.active_modifier_count,
            self.total_modifier_count,
            if self.cage_overlay_visible { "ON" } else { "OFF" },
        )
    }

    /// Structured key-value metadata pairs ready to attach to Splicy `SXMG` exports.
    pub fn to_sxmg_metadata(&self) -> Vec<(String, String)> {
        let dims = self.dimensions();
        vec![
            ("mesh.vertices".to_string(), self.vertex_count.to_string()),
            ("mesh.edges".to_string(), self.edge_count.to_string()),
            ("mesh.faces".to_string(), self.face_count.to_string()),
            ("mesh.quads".to_string(), self.quad_count.to_string()),
            ("mesh.triangles".to_string(), self.triangle_count.to_string()),
            (
                "mesh.signed_volume".to_string(),
                format!("{:.6}", self.signed_volume),
            ),
            (
                "mesh.euler".to_string(),
                self.euler_characteristic.to_string(),
            ),
            (
                "mesh.bounds_dims".to_string(),
                format!("{:.4},{:.4},{:.4}", dims.x, dims.y, dims.z),
            ),
            (
                "mesh.modifiers_active".to_string(),
                self.active_modifier_count.to_string(),
            ),
        ]
    }
}

// ---------------------------------------------------------------------------
// Viewport Tool Actions
// ---------------------------------------------------------------------------

/// Interactive UI/viewport actions dispatched to [`ModifierStackUi::dispatch`].
#[derive(Clone, Debug, PartialEq)]
pub enum ViewportToolAction {
    /// Append a new modifier to the end of the stack and select it.
    AddModifier {
        name: String,
        modifier: MeshModifier,
    },
    /// Remove a modifier by ID.
    RemoveModifier { id: u64 },
    /// Move a modifier to `new_index` (clamped to valid bounds).
    MoveModifier { id: u64, new_index: usize },
    /// Move a modifier one slot earlier in evaluation order.
    MoveModifierUp { id: u64 },
    /// Move a modifier one slot later in evaluation order.
    MoveModifierDown { id: u64 },
    /// Toggle a modifier's muted state.
    ToggleMuteModifier { id: u64 },
    /// Explicitly set a modifier's muted state.
    SetModifierMuted { id: u64, muted: bool },
    /// Destructively bake a single modifier into `base_mesh` and remove it from the stack.
    /// (Undoable via [`ViewportToolAction::Undo`].)
    ApplyModifier { id: u64 },
    /// Destructively bake all active modifiers into `base_mesh` and clear the stack.
    /// (Undoable via [`ViewportToolAction::Undo`].)
    ApplyAllModifiers,
    /// Update a Subdivision modifier's live level (clamped to `0..=4`).
    SetSubdivLevel { id: u64, level: u32 },
    /// Update a Subdivision modifier's edge-crease slider weight (clamped to `0.0..=5.0`).
    SetSubdivCreaseWeight { id: u64, weight: f32 },
    /// Toggle uniform vs per-edge crease application on a Subdivision modifier.
    SetSubdivUniformCrease { id: u64, uniform: bool },
    /// Set interactive crease sharpness (`0.0..=5.0`) on a single base-cage edge `(a, b)`.
    SetBaseEdgeCrease { a: u32, b: u32, weight: f32 },
    /// Clear all per-edge creases on the base cage.
    ClearBaseEdgeCreases,
    /// Switch the Boolean operation (`Union`, `Subtract`, `Intersect`) on a CSG modifier.
    SetCsgOperation { id: u64, operation: CsgOperation },
    /// Switch the primitive shape on a CSG modifier.
    SetCsgPrimitive {
        id: u64,
        primitive: CsgPrimitiveKind,
    },
    /// Update the 3D transform of a CSG modifier's operand.
    SetCsgOperandTransform {
        id: u64,
        transform: OperandTransform,
    },
    /// Toggle visibility of the base control-cage wireframe overlay.
    ToggleCageOverlay,
    /// Explicitly set visibility of the base control-cage wireframe overlay.
    SetCageOverlay(bool),
    /// Select or deselect a modifier in the UI inspector (does not push undo history).
    SelectModifier(Option<u64>),
    /// Revert to the previous snapshot in the undo stack.
    Undo,
    /// Re-apply the next snapshot in the redo stack.
    Redo,
}

// ---------------------------------------------------------------------------
// Undo/Redo Snapshot & ModifierStackUi Controller
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
struct StackSnapshot {
    base_mesh: SubdivMesh,
    modifiers: Vec<ModifierEntry>,
    selected_modifier: Option<u64>,
    show_cage_overlay: bool,
}

/// Polyamour's Non-Destructive Subdivision & Boolean CSG Modifier Stack UI Controller.
#[derive(Clone, Debug)]
pub struct ModifierStackUi {
    base_mesh: SubdivMesh,
    modifiers: Vec<ModifierEntry>,
    selected_modifier: Option<u64>,
    show_cage_overlay: bool,
    next_modifier_id: u64,
    undo_stack: Vec<StackSnapshot>,
    redo_stack: Vec<StackSnapshot>,
    max_history: usize,
    evaluated_mesh: SubdivMesh,
    stats: ViewportMeshStats,
}

impl ModifierStackUi {
    /// Create a new modifier stack controller wrapping `base_mesh`.
    pub fn new(base_mesh: SubdivMesh) -> Self {
        let stats = ViewportMeshStats::from_mesh(&base_mesh, 0, 0, true);
        let evaluated_mesh = base_mesh.clone();
        Self {
            base_mesh,
            modifiers: Vec::new(),
            selected_modifier: None,
            show_cage_overlay: true,
            next_modifier_id: 1,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            max_history: DEFAULT_MAX_HISTORY,
            evaluated_mesh,
            stats,
        }
    }

    /// Create a controller initialized with a centered cube of `half_extent`.
    pub fn default_cube(half_extent: f32) -> Self {
        Self::new(SubdivMesh::cube(half_extent))
    }

    /// Configure the maximum number of undo snapshots retained (clamped to `>= 1`).
    pub fn with_max_history(mut self, max_history: usize) -> Self {
        self.max_history = max_history.max(1);
        if self.undo_stack.len() > self.max_history {
            let excess = self.undo_stack.len() - self.max_history;
            self.undo_stack.drain(0..excess);
        }
        self
    }

    /// Immutable reference to the original non-destructive base cage mesh.
    pub fn base_mesh(&self) -> &SubdivMesh {
        &self.base_mesh
    }

    /// Immutable reference to the live evaluated mesh after all active modifiers.
    pub fn evaluated_mesh(&self) -> &SubdivMesh {
        &self.evaluated_mesh
    }

    /// Export the evaluated mesh as a `sex_3d::mesh::Mesh` for viewport drawing or export.
    pub fn evaluated_sex3d(&self) -> Mesh {
        self.evaluated_mesh.to_sex3d()
    }

    /// Export the evaluated mesh as a [`CsgSolid`].
    pub fn evaluated_csg_solid(&self) -> CsgSolid {
        subdiv_mesh_to_csg_solid(&self.evaluated_mesh, DEFAULT_EPSILON)
    }

    /// Live viewport metrics for HUD display and Splicy `SXMG` export.
    pub fn stats(&self) -> &ViewportMeshStats {
        &self.stats
    }

    /// Ordered slice of modifiers in the stack.
    pub fn modifiers(&self) -> &[ModifierEntry] {
        &self.modifiers
    }

    /// Look up a modifier entry by ID.
    pub fn modifier(&self, id: u64) -> Option<&ModifierEntry> {
        self.modifiers.iter().find(|m| m.id == id)
    }

    /// Currently selected modifier ID in the UI inspector.
    pub fn selected_modifier(&self) -> Option<u64> {
        self.selected_modifier
    }

    /// Whether the base control-cage wireframe overlay is enabled.
    pub fn show_cage_overlay(&self) -> bool {
        self.show_cage_overlay
    }

    /// Return unique undirected wireframe edge segments `(p0, p1)` of the base control cage
    /// when `show_cage_overlay` is enabled, or an empty vector when hidden.
    pub fn cage_wireframe_edges(&self) -> Vec<(Vec3, Vec3)> {
        if !self.show_cage_overlay {
            return Vec::new();
        }
        let mut seen: HashSet<(u32, u32)> = HashSet::new();
        let mut segments = Vec::new();
        for face in &self.base_mesh.faces {
            let k = face.len();
            if k < 2 {
                continue;
            }
            for i in 0..k {
                let a = face[i];
                let b = face[(i + 1) % k];
                if a == b {
                    continue;
                }
                let key = canonical_edge(a, b);
                if seen.insert(key) {
                    if let (Some(&pa), Some(&pb)) = (
                        self.base_mesh.vertices.get(key.0 as usize),
                        self.base_mesh.vertices.get(key.1 as usize),
                    ) {
                        segments.push((pa, pb));
                    }
                }
            }
        }
        segments
    }

    /// Whether an undo step is available.
    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    /// Whether a redo step is available.
    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    /// Number of snapshots currently stored on the undo stack.
    pub fn undo_depth(&self) -> usize {
        self.undo_stack.len()
    }

    /// Number of snapshots currently stored on the redo stack.
    pub fn redo_depth(&self) -> usize {
        self.redo_stack.len()
    }

    /// Dispatch a [`ViewportToolAction`], updating undo/redo history and re-evaluating
    /// the modifier stack and viewport stats as needed.
    ///
    /// Returns `true` if the controller state changed.
    pub fn dispatch(&mut self, action: ViewportToolAction) -> bool {
        match action {
            ViewportToolAction::Undo => return self.undo(),
            ViewportToolAction::Redo => return self.redo(),
            ViewportToolAction::SelectModifier(id) => {
                let valid = id.filter(|target| self.modifiers.iter().any(|m| m.id == *target));
                if self.selected_modifier == valid {
                    return false;
                }
                self.selected_modifier = valid;
                return true;
            }
            _ => {}
        }

        let before = self.snapshot();
        let changed = match action {
            ViewportToolAction::AddModifier { name, modifier } => {
                let normalized = normalize_modifier(modifier);
                let id = self.next_modifier_id;
                self.next_modifier_id = self.next_modifier_id.saturating_add(1);
                self.modifiers.push(ModifierEntry {
                    id,
                    name,
                    muted: false,
                    modifier: normalized,
                });
                self.selected_modifier = Some(id);
                true
            }
            ViewportToolAction::RemoveModifier { id } => {
                if let Some(pos) = self.find_index(id) {
                    self.modifiers.remove(pos);
                    if self.selected_modifier == Some(id) {
                        self.selected_modifier = self.modifiers.first().map(|m| m.id);
                    }
                    true
                } else {
                    false
                }
            }
            ViewportToolAction::MoveModifier { id, new_index } => {
                if let Some(old_idx) = self.find_index(id) {
                    let target = new_index.min(self.modifiers.len().saturating_sub(1));
                    if old_idx != target {
                        let entry = self.modifiers.remove(old_idx);
                        self.modifiers.insert(target, entry);
                        true
                    } else {
                        false
                    }
                } else {
                    false
                }
            }
            ViewportToolAction::MoveModifierUp { id } => {
                if let Some(idx) = self.find_index(id) {
                    if idx > 0 {
                        self.modifiers.swap(idx, idx - 1);
                        true
                    } else {
                        false
                    }
                } else {
                    false
                }
            }
            ViewportToolAction::MoveModifierDown { id } => {
                if let Some(idx) = self.find_index(id) {
                    if idx + 1 < self.modifiers.len() {
                        self.modifiers.swap(idx, idx + 1);
                        true
                    } else {
                        false
                    }
                } else {
                    false
                }
            }
            ViewportToolAction::ToggleMuteModifier { id } => {
                if let Some(entry) = self.modifiers.iter_mut().find(|m| m.id == id) {
                    entry.muted = !entry.muted;
                    true
                } else {
                    false
                }
            }
            ViewportToolAction::SetModifierMuted { id, muted } => {
                if let Some(entry) = self.modifiers.iter_mut().find(|m| m.id == id) {
                    if entry.muted != muted {
                        entry.muted = muted;
                        true
                    } else {
                        false
                    }
                } else {
                    false
                }
            }
            ViewportToolAction::ApplyModifier { id } => {
                if let Some(pos) = self.find_index(id) {
                    let entry = self.modifiers.remove(pos);
                    self.base_mesh = entry.modifier.apply_to(&self.base_mesh);
                    if self.selected_modifier == Some(id) {
                        self.selected_modifier = self.modifiers.first().map(|m| m.id);
                    }
                    true
                } else {
                    false
                }
            }
            ViewportToolAction::ApplyAllModifiers => {
                if self.modifiers.is_empty() {
                    false
                } else {
                    self.base_mesh = self.evaluated_mesh.clone();
                    self.modifiers.clear();
                    self.selected_modifier = None;
                    true
                }
            }
            ViewportToolAction::SetSubdivLevel { id, level } => {
                let clamped = clamp_subdiv_level(level);
                if let Some(entry) = self.modifiers.iter_mut().find(|m| m.id == id) {
                    if let MeshModifier::Subdivision {
                        level: ref mut cur, ..
                    } = entry.modifier
                    {
                        if *cur != clamped {
                            *cur = clamped;
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                } else {
                    false
                }
            }
            ViewportToolAction::SetSubdivCreaseWeight { id, weight } => {
                let clamped = clamp_crease_weight(weight);
                if let Some(entry) = self.modifiers.iter_mut().find(|m| m.id == id) {
                    if let MeshModifier::Subdivision {
                        crease_weight: ref mut cur,
                        ..
                    } = entry.modifier
                    {
                        if (*cur - clamped).abs() > 1e-6 {
                            *cur = clamped;
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                } else {
                    false
                }
            }
            ViewportToolAction::SetSubdivUniformCrease { id, uniform } => {
                if let Some(entry) = self.modifiers.iter_mut().find(|m| m.id == id) {
                    if let MeshModifier::Subdivision {
                        uniform_crease: ref mut cur,
                        ..
                    } = entry.modifier
                    {
                        if *cur != uniform {
                            *cur = uniform;
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                } else {
                    false
                }
            }
            ViewportToolAction::SetBaseEdgeCrease { a, b, weight } => {
                if a == b
                    || (a as usize) >= self.base_mesh.vertices.len()
                    || (b as usize) >= self.base_mesh.vertices.len()
                {
                    false
                } else {
                    let clamped = clamp_crease_weight(weight);
                    let prev = self.base_mesh.crease(a, b);
                    if (prev - clamped).abs() <= 1e-6 {
                        false
                    } else {
                        self.base_mesh.set_crease(a, b, clamped);
                        true
                    }
                }
            }
            ViewportToolAction::ClearBaseEdgeCreases => {
                if self.base_mesh.creases.is_empty() {
                    false
                } else {
                    self.base_mesh.creases.clear();
                    true
                }
            }
            ViewportToolAction::SetCsgOperation { id, operation } => {
                if let Some(entry) = self.modifiers.iter_mut().find(|m| m.id == id) {
                    if let MeshModifier::BooleanCsg {
                        operation: ref mut cur,
                        ..
                    } = entry.modifier
                    {
                        if *cur != operation {
                            *cur = operation;
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                } else {
                    false
                }
            }
            ViewportToolAction::SetCsgPrimitive { id, primitive } => {
                if let Some(entry) = self.modifiers.iter_mut().find(|m| m.id == id) {
                    if let MeshModifier::BooleanCsg {
                        operand: ref mut op,
                        ..
                    } = entry.modifier
                    {
                        if op.primitive != primitive {
                            op.primitive = primitive;
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                } else {
                    false
                }
            }
            ViewportToolAction::SetCsgOperandTransform { id, transform } => {
                if let Some(entry) = self.modifiers.iter_mut().find(|m| m.id == id) {
                    if let MeshModifier::BooleanCsg {
                        operand: ref mut op,
                        ..
                    } = entry.modifier
                    {
                        if op.transform != transform {
                            op.transform = transform;
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                } else {
                    false
                }
            }
            ViewportToolAction::ToggleCageOverlay => {
                self.show_cage_overlay = !self.show_cage_overlay;
                true
            }
            ViewportToolAction::SetCageOverlay(visible) => {
                if self.show_cage_overlay != visible {
                    self.show_cage_overlay = visible;
                    true
                } else {
                    false
                }
            }
            ViewportToolAction::SelectModifier(_)
            | ViewportToolAction::Undo
            | ViewportToolAction::Redo => unreachable!(),
        };

        if changed {
            self.push_undo(before);
            self.redo_stack.clear();
            self.reevaluate();
        }
        changed
    }

    fn find_index(&self, id: u64) -> Option<usize> {
        self.modifiers.iter().position(|m| m.id == id)
    }

    fn snapshot(&self) -> StackSnapshot {
        StackSnapshot {
            base_mesh: self.base_mesh.clone(),
            modifiers: self.modifiers.clone(),
            selected_modifier: self.selected_modifier,
            show_cage_overlay: self.show_cage_overlay,
        }
    }

    fn restore(&mut self, snap: StackSnapshot) {
        self.base_mesh = snap.base_mesh;
        self.modifiers = snap.modifiers;
        self.selected_modifier = snap.selected_modifier;
        self.show_cage_overlay = snap.show_cage_overlay;
        self.reevaluate();
    }

    fn push_undo(&mut self, snap: StackSnapshot) {
        if self.undo_stack.len() >= self.max_history {
            self.undo_stack.remove(0);
        }
        self.undo_stack.push(snap);
    }

    fn undo(&mut self) -> bool {
        let Some(prev) = self.undo_stack.pop() else {
            return false;
        };
        let current = self.snapshot();
        self.redo_stack.push(current);
        self.restore(prev);
        true
    }

    fn redo(&mut self) -> bool {
        let Some(next) = self.redo_stack.pop() else {
            return false;
        };
        let current = self.snapshot();
        self.push_undo(current);
        self.restore(next);
        true
    }

    fn reevaluate(&mut self) {
        let mut mesh = self.base_mesh.clone();
        let mut active_count = 0usize;
        for entry in &self.modifiers {
            if entry.muted {
                continue;
            }
            active_count += 1;
            mesh = entry.modifier.apply_to(&mesh);
        }
        self.stats = ViewportMeshStats::from_mesh(
            &mesh,
            active_count,
            self.modifiers.len(),
            self.show_cage_overlay,
        );
        self.evaluated_mesh = mesh;
    }
}

#[inline]
fn clamp_subdiv_level(level: u32) -> u32 {
    level.min(MAX_SUBDIV_LEVEL)
}

#[inline]
fn clamp_crease_weight(weight: f32) -> f32 {
    if weight.is_nan() {
        MIN_CREASE_WEIGHT
    } else {
        weight.clamp(MIN_CREASE_WEIGHT, MAX_CREASE_WEIGHT)
    }
}

fn normalize_modifier(modifier: MeshModifier) -> MeshModifier {
    match modifier {
        MeshModifier::Subdivision {
            level,
            crease_weight,
            uniform_crease,
        } => MeshModifier::Subdivision {
            level: clamp_subdiv_level(level),
            crease_weight: clamp_crease_weight(crease_weight),
            uniform_crease,
        },
        MeshModifier::BooleanCsg {
            operation,
            operand,
            epsilon,
        } => MeshModifier::BooleanCsg {
            operation,
            operand,
            epsilon: epsilon.max(1e-9),
        },
    }
}

// ---------------------------------------------------------------------------
// Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subdiv_level_clamping_and_non_destructive_cage_preservation() {
        let mut ui = ModifierStackUi::default_cube(1.0);
        assert_eq!(ui.stats().vertex_count, 8);
        assert_eq!(ui.stats().quad_count, 6);
        assert_eq!(ui.stats().triangle_count, 12);
        assert_eq!(ui.stats().euler_characteristic, 2);

        // Add SubD at level 1.
        assert!(ui.dispatch(ViewportToolAction::AddModifier {
            name: "Subsurf".to_string(),
            modifier: MeshModifier::subdivision(1, 0.0, true),
        }));
        let id = ui.selected_modifier().unwrap();
        assert_eq!(ui.stats().vertex_count, 26);
        assert_eq!(ui.stats().quad_count, 24);
        assert_eq!(ui.stats().triangle_count, 48);
        assert_eq!(ui.stats().euler_characteristic, 2);

        // Increase live level to 2.
        assert!(ui.dispatch(ViewportToolAction::SetSubdivLevel { id, level: 2 }));
        assert_eq!(ui.stats().vertex_count, 98);
        assert_eq!(ui.stats().quad_count, 96);
        assert_eq!(ui.stats().triangle_count, 192);
        assert_eq!(ui.stats().euler_characteristic, 2);

        // Out-of-range level (9) clamps to MAX_SUBDIV_LEVEL (4).
        assert!(ui.dispatch(ViewportToolAction::SetSubdivLevel { id, level: 9 }));
        match ui.modifier(id).unwrap().modifier {
            MeshModifier::Subdivision { level, .. } => assert_eq!(level, MAX_SUBDIV_LEVEL),
            _ => panic!("expected Subdivision modifier"),
        }
        assert_eq!(ui.stats().quad_count, 6 * 4_usize.pow(4)); // 1536 quads
        assert_eq!(ui.stats().euler_characteristic, 2);

        // Return to level 0 -> restores exact base cube without modifying base_mesh.
        assert!(ui.dispatch(ViewportToolAction::SetSubdivLevel { id, level: 0 }));
        assert_eq!(ui.stats().vertex_count, 8);
        assert_eq!(ui.stats().quad_count, 6);
        assert_eq!(ui.base_mesh().vertices.len(), 8);
        assert_eq!(ui.base_mesh().faces.len(), 6);
    }

    #[test]
    fn subdiv_interactive_crease_slider_and_per_edge_creases() {
        let mut ui = ModifierStackUi::default_cube(1.0);
        assert!(ui.dispatch(ViewportToolAction::AddModifier {
            name: "Subsurf".to_string(),
            modifier: MeshModifier::subdivision(2, 0.0, true),
        }));
        let id = ui.selected_modifier().unwrap();

        let smooth_vol = ui.stats().signed_volume;

        // Interactive slider at 0.5 produces strictly higher volume than smooth (0.0).
        assert!(ui.dispatch(ViewportToolAction::SetSubdivCreaseWeight { id, weight: 0.5 }));
        let half_vol = ui.stats().signed_volume;

        // Interactive slider at 5.0 (max) preserves full cube volume (8.0) across 2 levels.
        assert!(ui.dispatch(ViewportToolAction::SetSubdivCreaseWeight {
            id,
            weight: 99.0, // clamps to MAX_CREASE_WEIGHT = 5.0
        }));
        match ui.modifier(id).unwrap().modifier {
            MeshModifier::Subdivision { crease_weight, .. } => {
                assert!((crease_weight - MAX_CREASE_WEIGHT).abs() < 1e-6);
            }
            _ => panic!("expected Subdivision modifier"),
        }
        let sharp_vol = ui.stats().signed_volume;

        assert!(
            smooth_vol < half_vol && half_vol < sharp_vol,
            "expected smooth({smooth_vol}) < half({half_vol}) < sharp({sharp_vol})"
        );
        assert!(
            (sharp_vol - 8.0).abs() < 1e-3,
            "expected sharp volume ~8.0, got {sharp_vol}"
        );

        // Switch to per-edge crease mode and crease a single edge on the base cage.
        assert!(ui.dispatch(ViewportToolAction::SetSubdivUniformCrease {
            id,
            uniform: false,
        }));
        let no_base_crease_vol = ui.stats().signed_volume;
        assert!((no_base_crease_vol - smooth_vol).abs() < 1e-4);

        assert!(ui.dispatch(ViewportToolAction::SetBaseEdgeCrease {
            a: 0,
            b: 1,
            weight: 3.0,
        }));
        assert!((ui.base_mesh().crease(0, 1) - 3.0).abs() < 1e-6);
        assert!(ui.stats().signed_volume > no_base_crease_vol);

        assert!(ui.dispatch(ViewportToolAction::ClearBaseEdgeCreases));
        assert!((ui.stats().signed_volume - smooth_vol).abs() < 1e-4);
    }

    #[test]
    fn cage_wireframe_overlay_toggle_returns_control_edges() {
        let mut ui = ModifierStackUi::default_cube(1.0);
        ui.dispatch(ViewportToolAction::AddModifier {
            name: "Subsurf".to_string(),
            modifier: MeshModifier::subdivision(2, 0.0, true),
        });

        // Enabled by default: returns the 12 edges of the base cube control cage.
        assert!(ui.show_cage_overlay());
        assert!(ui.stats().cage_overlay_visible);
        assert_eq!(ui.cage_wireframe_edges().len(), 12);

        // Toggle off -> wireframe edge list empties while evaluated mesh stays subdivided.
        assert!(ui.dispatch(ViewportToolAction::ToggleCageOverlay));
        assert!(!ui.show_cage_overlay());
        assert!(!ui.stats().cage_overlay_visible);
        assert!(ui.cage_wireframe_edges().is_empty());
        assert_eq!(ui.stats().quad_count, 96);

        // Explicit SetCageOverlay(true) restores cage edges.
        assert!(ui.dispatch(ViewportToolAction::SetCageOverlay(true)));
        assert_eq!(ui.cage_wireframe_edges().len(), 12);
    }

    #[test]
    fn csg_boolean_union_subtract_intersect_volumes_and_aabbs() {
        // Base cube: [-1, 1]^3 (volume 8.0).
        // Operand box: [0, 2] x [-1, 1] x [-1, 1] (volume 8.0, overlap volume 4.0).
        let mut ui = ModifierStackUi::default_cube(1.0);
        let operand = CsgOperand::new(CsgPrimitiveKind::Box {
            half_extents: Vec3::ONE,
        })
        .with_transform(OperandTransform::identity().with_translation(Vec3::new(1.0, 0.0, 0.0)));

        assert!(ui.dispatch(ViewportToolAction::AddModifier {
            name: "Bool".to_string(),
            modifier: MeshModifier::boolean_csg(CsgOperation::Union, operand),
        }));
        let id = ui.selected_modifier().unwrap();

        // Union: volume = 8 + 8 - 4 = 12.0, AABB = [-1, 2] x [-1, 1] x [-1, 1].
        assert!(
            (ui.stats().signed_volume - 12.0).abs() < 1e-2,
            "union volume expected 12.0, got {}",
            ui.stats().signed_volume
        );
        assert!(ui.stats().aabb.min.approx_eq(Vec3::new(-1.0, -1.0, -1.0), 1e-3));
        assert!(ui.stats().aabb.max.approx_eq(Vec3::new(2.0, 1.0, 1.0), 1e-3));

        // Subtract: volume = 8 - 4 = 4.0, AABB = [-1, 0] x [-1, 1] x [-1, 1].
        assert!(ui.dispatch(ViewportToolAction::SetCsgOperation {
            id,
            operation: CsgOperation::Subtract,
        }));
        assert!(
            (ui.stats().signed_volume - 4.0).abs() < 1e-2,
            "subtract volume expected 4.0, got {}",
            ui.stats().signed_volume
        );
        assert!(ui.stats().aabb.min.approx_eq(Vec3::new(-1.0, -1.0, -1.0), 1e-3));
        assert!(ui.stats().aabb.max.approx_eq(Vec3::new(0.0, 1.0, 1.0), 1e-3));

        // Intersect: volume = 4.0, AABB = [0, 1] x [-1, 1] x [-1, 1].
        assert!(ui.dispatch(ViewportToolAction::SetCsgOperation {
            id,
            operation: CsgOperation::Intersect,
        }));
        assert!(
            (ui.stats().signed_volume - 4.0).abs() < 1e-2,
            "intersect volume expected 4.0, got {}",
            ui.stats().signed_volume
        );
        assert!(ui.stats().aabb.min.approx_eq(Vec3::new(0.0, -1.0, -1.0), 1e-3));
        assert!(ui.stats().aabb.max.approx_eq(Vec3::new(1.0, 1.0, 1.0), 1e-3));
    }

    #[test]
    fn csg_live_operand_transform_and_primitive_switching() {
        let mut ui = ModifierStackUi::default_cube(1.0);
        let operand = CsgOperand::new(CsgPrimitiveKind::unit_box());

        ui.dispatch(ViewportToolAction::AddModifier {
            name: "Cutter".to_string(),
            modifier: MeshModifier::boolean_csg(CsgOperation::Subtract, operand),
        });
        let id = ui.selected_modifier().unwrap();

        // Centered unit box (vol 1.0) subtracted from [-1, 1]^3 (vol 8.0) -> vol 7.0.
        assert!(
            (ui.stats().signed_volume - 7.0).abs() < 1e-2,
            "expected 7.0, got {}",
            ui.stats().signed_volume
        );

        // Live transform: move cutter outside base cube -> no overlap -> vol returns to 8.0.
        assert!(ui.dispatch(ViewportToolAction::SetCsgOperandTransform {
            id,
            transform: OperandTransform::identity().with_translation(Vec3::new(5.0, 0.0, 0.0)),
        }));
        assert!((ui.stats().signed_volume - 8.0).abs() < 1e-2);

        // Live primitive switch to centered sphere (radius 0.5, vol ≈ 0.5236) -> vol ≈ 7.48.
        assert!(ui.dispatch(ViewportToolAction::SetCsgOperandTransform {
            id,
            transform: OperandTransform::identity(),
        }));
        assert!(ui.dispatch(ViewportToolAction::SetCsgPrimitive {
            id,
            primitive: CsgPrimitiveKind::default_sphere(0.5),
        }));
        let sphere_cut_vol = ui.stats().signed_volume;
        assert!(
            sphere_cut_vol > 7.3 && sphere_cut_vol < 7.65,
            "expected sphere-cut volume ~7.48, got {sphere_cut_vol}"
        );

        // Live primitive switch to cylinder through the cube (radius 0.4, height 3.0) -> removes π*0.16*2 ≈ 1.005.
        assert!(ui.dispatch(ViewportToolAction::SetCsgPrimitive {
            id,
            primitive: CsgPrimitiveKind::default_cylinder(0.4, 3.0),
        }));
        let cyl_cut_vol = ui.stats().signed_volume;
        assert!(
            cyl_cut_vol > 6.85 && cyl_cut_vol < 7.15,
            "expected cylinder-cut volume ~7.0, got {cyl_cut_vol}"
        );
    }

    #[test]
    fn modifier_mute_unmute_is_non_destructive() {
        let mut ui = ModifierStackUi::default_cube(1.0);
        ui.dispatch(ViewportToolAction::AddModifier {
            name: "SubD".to_string(),
            modifier: MeshModifier::subdivision(1, 0.0, true),
        });
        let subd_id = ui.selected_modifier().unwrap();

        let cutter = CsgOperand::new(CsgPrimitiveKind::Box {
            half_extents: Vec3::ONE,
        })
        .with_transform(OperandTransform::identity().with_translation(Vec3::new(1.0, 0.0, 0.0)));
        ui.dispatch(ViewportToolAction::AddModifier {
            name: "BoolSub".to_string(),
            modifier: MeshModifier::boolean_csg(CsgOperation::Subtract, cutter),
        });
        let csg_id = ui.selected_modifier().unwrap();

        assert_eq!(ui.stats().total_modifier_count, 2);
        assert_eq!(ui.stats().active_modifier_count, 2);
        let both_active_vol = ui.stats().signed_volume;

        // Mute CSG -> only SubD active.
        assert!(ui.dispatch(ViewportToolAction::ToggleMuteModifier { id: csg_id }));
        assert_eq!(ui.stats().active_modifier_count, 1);
        assert_eq!(ui.stats().quad_count, 24);
        assert!(ui.stats().signed_volume > both_active_vol);

        // Mute SubD as well -> exact base cube restored.
        assert!(ui.dispatch(ViewportToolAction::SetModifierMuted {
            id: subd_id,
            muted: true,
        }));
        assert_eq!(ui.stats().active_modifier_count, 0);
        assert_eq!(ui.stats().vertex_count, 8);
        assert!((ui.stats().signed_volume - 8.0).abs() < 1e-4);

        // Unmute both -> restores exact previous evaluated volume.
        assert!(ui.dispatch(ViewportToolAction::SetModifierMuted {
            id: subd_id,
            muted: false,
        }));
        assert!(ui.dispatch(ViewportToolAction::ToggleMuteModifier { id: csg_id }));
        assert_eq!(ui.stats().active_modifier_count, 2);
        assert!((ui.stats().signed_volume - both_active_vol).abs() < 1e-4);
    }

    #[test]
    fn modifier_reordering_changes_evaluation_result() {
        let mut ui = ModifierStackUi::default_cube(1.0);

        // Stack order A: [SubD(1), BooleanCsg(Union shifted box)]
        // SubD rounds the base cube first, then CSG unions a sharp un-subdivided box (vol 8.0),
        // keeping the sharp box's volume (~9.5+).
        ui.dispatch(ViewportToolAction::AddModifier {
            name: "SubD".to_string(),
            modifier: MeshModifier::subdivision(1, 0.0, true),
        });
        let subd_id = ui.selected_modifier().unwrap();

        let annex = CsgOperand::new(CsgPrimitiveKind::Box {
            half_extents: Vec3::ONE,
        })
        .with_transform(OperandTransform::identity().with_translation(Vec3::new(1.0, 0.0, 0.0)));
        ui.dispatch(ViewportToolAction::AddModifier {
            name: "AnnexUnion".to_string(),
            modifier: MeshModifier::boolean_csg(CsgOperation::Union, annex),
        });
        let csg_id = ui.selected_modifier().unwrap();

        let order_subd_then_csg_vol = ui.stats().signed_volume;

        // Reorder to B: [BooleanCsg(Union shifted box), SubD(1)] via MoveModifierUp.
        // CSG unions the two boxes into a 3x2x2 prism (vol 12.0) first, then SubD(1) rounds the
        // entire combined solid (~5.0), producing an all-quad mesh with much smaller volume.
        assert!(ui.dispatch(ViewportToolAction::MoveModifierUp { id: csg_id }));
        assert_eq!(ui.modifiers()[0].id, csg_id);
        assert_eq!(ui.modifiers()[1].id, subd_id);

        let order_csg_then_subd_vol = ui.stats().signed_volume;
        assert_eq!(
            ui.stats().quad_count,
            ui.stats().face_count,
            "SubD running last must produce an all-quad mesh"
        );
        assert!(
            order_subd_then_csg_vol > order_csg_then_subd_vol + 1.0,
            "reordering SubD and CSG Union must yield distinct volumes: {order_subd_then_csg_vol} vs {order_csg_then_subd_vol}"
        );

        // MoveModifierDown restores original order and exact original volume.
        assert!(ui.dispatch(ViewportToolAction::MoveModifierDown { id: csg_id }));
        assert_eq!(ui.modifiers()[0].id, subd_id);
        assert!((ui.stats().signed_volume - order_subd_then_csg_vol).abs() < 1e-4);
    }

    #[test]
    fn modifier_apply_and_apply_all_bakes_into_base_mesh() {
        let mut ui = ModifierStackUi::default_cube(1.0);
        ui.dispatch(ViewportToolAction::AddModifier {
            name: "SubD1".to_string(),
            modifier: MeshModifier::subdivision(1, 0.0, true),
        });
        let subd_id = ui.selected_modifier().unwrap();
        ui.dispatch(ViewportToolAction::AddModifier {
            name: "SubD2".to_string(),
            modifier: MeshModifier::subdivision(1, 0.0, true),
        });

        let eval_before_apply = ui.evaluated_mesh().clone();
        assert_eq!(ui.base_mesh().faces.len(), 6);

        // Apply first SubD modifier: base_mesh becomes 24-quad mesh, stack has 1 modifier left,
        // and final evaluated mesh remains identical (96 quads).
        assert!(ui.dispatch(ViewportToolAction::ApplyModifier { id: subd_id }));
        assert_eq!(ui.base_mesh().faces.len(), 24);
        assert_eq!(ui.modifiers().len(), 1);
        assert_eq!(ui.evaluated_mesh().faces.len(), eval_before_apply.faces.len());

        // ApplyAllModifiers bakes remaining stack into base_mesh and clears stack.
        assert!(ui.dispatch(ViewportToolAction::ApplyAllModifiers));
        assert_eq!(ui.base_mesh().faces.len(), 96);
        assert!(ui.modifiers().is_empty());
        assert_eq!(ui.stats().quad_count, 96);
    }

    #[test]
    fn undo_redo_history_across_subd_csg_reorder_and_apply() {
        let mut ui = ModifierStackUi::default_cube(1.0).with_max_history(16);
        assert!(!ui.can_undo());
        assert!(!ui.can_redo());

        // Step 1: Add SubD(1)
        ui.dispatch(ViewportToolAction::AddModifier {
            name: "SubD".to_string(),
            modifier: MeshModifier::subdivision(1, 0.0, true),
        });
        let subd_id = ui.selected_modifier().unwrap();

        // Step 2: Set level to 2
        ui.dispatch(ViewportToolAction::SetSubdivLevel {
            id: subd_id,
            level: 2,
        });

        // Step 3: ApplyAllModifiers
        ui.dispatch(ViewportToolAction::ApplyAllModifiers);
        assert_eq!(ui.base_mesh().faces.len(), 96);
        assert!(ui.modifiers().is_empty());
        assert_eq!(ui.undo_depth(), 3);

        // Undo Step 3 -> restores non-destructive stack with base cube (6 faces) and SubD(2).
        assert!(ui.dispatch(ViewportToolAction::Undo));
        assert_eq!(ui.base_mesh().faces.len(), 6);
        assert_eq!(ui.modifiers().len(), 1);
        assert_eq!(ui.stats().quad_count, 96);
        assert_eq!(ui.redo_depth(), 1);

        // Undo Step 2 -> SubD(1) (24 quads).
        assert!(ui.dispatch(ViewportToolAction::Undo));
        assert_eq!(ui.stats().quad_count, 24);
        assert_eq!(ui.redo_depth(), 2);

        // Redo Step 2 -> back to SubD(2) (96 quads).
        assert!(ui.dispatch(ViewportToolAction::Redo));
        assert_eq!(ui.stats().quad_count, 96);
        assert_eq!(ui.redo_depth(), 1);

        // New edit clears redo stack.
        assert!(ui.dispatch(ViewportToolAction::ToggleMuteModifier { id: subd_id }));
        assert!(!ui.can_redo());
        assert_eq!(ui.stats().quad_count, 6);
    }

    #[test]
    fn viewport_mesh_stats_and_sxmg_metadata_accuracy() {
        let ui = ModifierStackUi::default_cube(1.5);
        // Cube [-1.5, 1.5]^3 -> side = 3.0, volume = 27.0, V=8, E=12, F=6, Q=6, T=12, χ=2.
        let stats = ui.stats();
        assert_eq!(stats.vertex_count, 8);
        assert_eq!(stats.edge_count, 12);
        assert_eq!(stats.face_count, 6);
        assert_eq!(stats.quad_count, 6);
        assert_eq!(stats.triangle_count, 12);
        assert_eq!(stats.ngon_count, 0);
        assert_eq!(stats.boundary_edge_count, 0);
        assert_eq!(stats.euler_characteristic, 2);
        assert!((stats.signed_volume - 27.0).abs() < 1e-4);
        assert!(stats.dimensions().approx_eq(Vec3::splat(3.0), 1e-5));

        let hud = stats.hud_summary();
        assert!(hud.contains("Verts: 8"));
        assert!(hud.contains("Quads: 6"));
        assert!(hud.contains("Tris: 12"));
        assert!(hud.contains("χ: 2"));
        assert!(hud.contains("Cage: ON"));

        let meta = stats.to_sxmg_metadata();
        assert!(meta.iter().any(|(k, v)| k == "mesh.vertices" && v == "8"));
        assert!(meta.iter().any(|(k, v)| k == "mesh.triangles" && v == "12"));
        assert!(meta.iter().any(|(k, v)| k == "mesh.euler" && v == "2"));

        // Verify sex_3d::mesh::Mesh and CsgSolid export helpers match stats.
        let sex3d = ui.evaluated_sex3d();
        assert_eq!(sex3d.positions.len(), 8);
        assert_eq!(sex3d.faces.len(), 6);
        let solid = ui.evaluated_csg_solid();
        assert!((solid.signed_volume() - 27.0).abs() < 1e-4);

        // Ensure open-grid boundary edges are also reported accurately.
        let open_ui = ModifierStackUi::new(SubdivMesh::open_grid(2, 2, 2.0, 2.0));
        assert_eq!(open_ui.stats().boundary_edge_count, 8);
        assert_eq!(open_ui.stats().euler_characteristic, 1);
    }
}
