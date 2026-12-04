// SPDX-License-Identifier: GPL-3.0-only
//! Pure-Rust spatial sculpting brush engine for Polyamour.
//!
//! Provides non-destructive / incremental vertex sculpting on indexed triangle
//! meshes `(Vec<[f32; 3]>, Vec<[u32; 3]>)` with:
//! - [`BrushKind`]: `Draw`, `Clay`, `Smooth`, `Inflate`, `Pinch`, `Grab`.
//! - [`FalloffCurve`]: `Smoothstep` (`1 - 3t² + 2t³`), `Cubic` (`(1 - t)³`), and `Linear` (`1 - t`).
//! - [`SymmetryFlags`]: simultaneous X, Y, and Z mirror symmetry passes accumulated
//!   symmetrically from pre-dab positions.
//! - Incremental affected-vertex normal recomputation over the 1-ring triangle
//!   neighborhood of modified vertices (leaving distant vertices untouched).
//! - Non-destructive base-mesh retention and compact per-stroke undo/redo patches
//!   via [`SculptEngine`].

use std::collections::{BTreeMap, BTreeSet};

/// Sculpting brush operation kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BrushKind {
    /// Displaces vertices along the weighted average surface normal of the brush footprint.
    Draw,
    /// Builds or levels geometry toward a reference plane offset along the footprint normal.
    Clay,
    /// Laplacian relaxation toward each vertex's 1-ring neighbor centroid (inverted = sharpen).
    Smooth,
    /// Pushes each vertex along its own unit vertex normal (inverted = deflate).
    Inflate,
    /// Pulls vertices radially toward the brush center (inverted = magnify/spread).
    Pinch,
    /// Translates vertices along a world-space drag delta.
    Grab,
}

/// Radial falloff curve evaluated over normalized distance `t = dist / radius` in `[0, 1]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FalloffCurve {
    /// Smooth Hermite S-curve: `1 - (3t² - 2t³)` (zero slope at `t = 0` and `t = 1`).
    Smoothstep,
    /// Cubic falloff: `(1 - t)³` (sharper peak at center, zero slope at outer rim).
    Cubic,
    /// Linear cone falloff: `1 - t`.
    Linear,
}

impl FalloffCurve {
    /// Evaluate the falloff weight in `[0.0, 1.0]` at Euclidean distance `dist`
    /// for a brush of `radius`. Returns `0.0` outside `radius` or when `radius <= 0`.
    #[inline]
    pub fn evaluate(self, dist: f32, radius: f32) -> f32 {
        if !radius.is_finite() || radius <= 0.0 || !dist.is_finite() || dist >= radius {
            return 0.0;
        }
        if dist <= 0.0 {
            return 1.0;
        }
        let t = (dist / radius).clamp(0.0, 1.0);
        match self {
            FalloffCurve::Smoothstep => {
                let s = t * t * (3.0 - 2.0 * t);
                (1.0 - s).clamp(0.0, 1.0)
            }
            FalloffCurve::Cubic => {
                let inv = 1.0 - t;
                (inv * inv * inv).clamp(0.0, 1.0)
            }
            FalloffCurve::Linear => (1.0 - t).clamp(0.0, 1.0),
        }
    }
}

/// Mirror symmetry axes across the origin planes `x = 0`, `y = 0`, `z = 0`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct SymmetryFlags {
    pub x: bool,
    pub y: bool,
    pub z: bool,
}

impl SymmetryFlags {
    pub const NONE: Self = Self { x: false, y: false, z: false };
    pub const X: Self = Self { x: true, y: false, z: false };
    pub const Y: Self = Self { x: false, y: true, z: false };
    pub const Z: Self = Self { x: false, y: false, z: true };
    pub const ALL: Self = Self { x: true, y: true, z: true };

    /// Enumerate all active mirror sign combinations `[sx, sy, sz]` (1, 2, 4, or 8 passes).
    /// Always starts with `[1.0, 1.0, 1.0]`.
    pub fn mirror_signs(self) -> Vec<[f32; 3]> {
        let xs: &[f32] = if self.x { &[1.0, -1.0] } else { &[1.0] };
        let ys: &[f32] = if self.y { &[1.0, -1.0] } else { &[1.0] };
        let zs: &[f32] = if self.z { &[1.0, -1.0] } else { &[1.0] };
        let mut out = Vec::with_capacity(xs.len() * ys.len() * zs.len());
        for &sx in xs {
            for &sy in ys {
                for &sz in zs {
                    out.push([sx, sy, sz]);
                }
            }
        }
        out
    }

    /// Mirror a 3D point or vector by component-wise sign multipliers.
    #[inline]
    pub fn mirror_vec(v: [f32; 3], signs: [f32; 3]) -> [f32; 3] {
        [v[0] * signs[0], v[1] * signs[1], v[2] * signs[2]]
    }
}

/// Brush configuration for a sculpting dab or stroke.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BrushParams {
    pub kind: BrushKind,
    /// Spatial influence radius in mesh units.
    pub radius: f32,
    /// Brush strength multiplier (typically in `(0.0, 1.0]`).
    pub strength: f32,
    /// Invert brush direction (carve instead of build, deflate instead of inflate, etc.).
    pub invert: bool,
    /// Radial falloff curve.
    pub falloff: FalloffCurve,
    /// Active X/Y/Z mirror symmetry flags.
    pub symmetry: SymmetryFlags,
}

impl BrushParams {
    pub fn new(kind: BrushKind, radius: f32, strength: f32) -> Self {
        Self {
            kind,
            radius,
            strength,
            invert: false,
            falloff: FalloffCurve::Smoothstep,
            symmetry: SymmetryFlags::NONE,
        }
    }

    #[inline]
    pub fn with_invert(mut self, invert: bool) -> Self {
        self.invert = invert;
        self
    }

    #[inline]
    pub fn with_falloff(mut self, falloff: FalloffCurve) -> Self {
        self.falloff = falloff;
        self
    }

    #[inline]
    pub fn with_symmetry(mut self, symmetry: SymmetryFlags) -> Self {
        self.symmetry = symmetry;
        self
    }
}

impl Default for BrushParams {
    fn default() -> Self {
        Self::new(BrushKind::Draw, 0.5, 0.5)
    }
}

/// Summary of vertices touched and normals incrementally refreshed by a dab.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DabResult {
    /// Sorted unique indices of vertices displaced by the dab.
    pub affected_verts: Vec<usize>,
    /// Number of vertices whose normals were incrementally recomputed.
    pub recomputed_normals: usize,
}

/// Indexed triangle mesh with cached adjacency, base-mesh snapshot, and
/// incremental normal recomputation for real-time sculpting.
#[derive(Clone, Debug)]
pub struct SculptMesh {
    positions: Vec<[f32; 3]>,
    base_positions: Vec<[f32; 3]>,
    triangles: Vec<[u32; 3]>,
    normals: Vec<[f32; 3]>,
    vert_tris: Vec<Vec<u32>>,
    neighbors: Vec<Vec<u32>>,
    last_recomputed_normals: usize,
}

impl SculptMesh {
    /// Construct a new sculpting mesh from positions and triangle indices.
    /// Builds 1-ring vertex adjacency and computes initial area-weighted normals.
    pub fn new(positions: Vec<[f32; 3]>, triangles: Vec<[u32; 3]>) -> Self {
        let nv = positions.len();
        let mut vert_tris: Vec<Vec<u32>> = vec![Vec::new(); nv];
        let mut nb_sets: Vec<BTreeSet<u32>> = vec![BTreeSet::new(); nv];

        for (ti, &[a, b, c]) in triangles.iter().enumerate() {
            let (ia, ib, ic) = (a as usize, b as usize, c as usize);
            if ia >= nv || ib >= nv || ic >= nv {
                continue;
            }
            let t = ti as u32;
            vert_tris[ia].push(t);
            vert_tris[ib].push(t);
            vert_tris[ic].push(t);

            nb_sets[ia].insert(b);
            nb_sets[ia].insert(c);
            nb_sets[ib].insert(a);
            nb_sets[ib].insert(c);
            nb_sets[ic].insert(a);
            nb_sets[ic].insert(b);
        }

        let neighbors: Vec<Vec<u32>> = nb_sets
            .into_iter()
            .map(|s| s.into_iter().collect())
            .collect();

        let base_positions = positions.clone();
        let mut mesh = Self {
            positions,
            base_positions,
            triangles,
            normals: vec![[0.0, 0.0, 1.0]; nv],
            vert_tris,
            neighbors,
            last_recomputed_normals: 0,
        };
        mesh.recompute_all_normals();
        mesh
    }

    #[inline]
    pub fn positions(&self) -> &[[f32; 3]] {
        &self.positions
    }

    #[inline]
    pub fn base_positions(&self) -> &[[f32; 3]] {
        &self.base_positions
    }

    #[inline]
    pub fn triangles(&self) -> &[[u32; 3]] {
        &self.triangles
    }

    #[inline]
    pub fn normals(&self) -> &[[f32; 3]] {
        &self.normals
    }

    #[inline]
    pub fn last_recomputed_normals(&self) -> usize {
        self.last_recomputed_normals
    }

    /// Non-destructive displacement vector from the original base position.
    #[inline]
    pub fn displacement(&self, vi: usize) -> [f32; 3] {
        sub3(self.positions[vi], self.base_positions[vi])
    }

    /// Restore all vertices to their original base positions and recompute normals.
    pub fn reset_to_base(&mut self) {
        self.positions.clone_from(&self.base_positions);
        self.recompute_all_normals();
    }

    /// Recompute area-weighted unit vertex normals for the entire mesh.
    pub fn recompute_all_normals(&mut self) {
        let nv = self.positions.len();
        let mut accum = vec![[0.0f32; 3]; nv];
        for &[a, b, c] in &self.triangles {
            let (ia, ib, ic) = (a as usize, b as usize, c as usize);
            if ia >= nv || ib >= nv || ic >= nv {
                continue;
            }
            let fn_area = face_normal_area(self.positions[ia], self.positions[ib], self.positions[ic]);
            accum[ia] = add3(accum[ia], fn_area);
            accum[ib] = add3(accum[ib], fn_area);
            accum[ic] = add3(accum[ic], fn_area);
        }
        for i in 0..nv {
            self.normals[i] = normalize_or(accum[i], self.normals[i]);
        }
        self.last_recomputed_normals = nv;
    }

    /// Incrementally recompute vertex normals ONLY for vertices in the 1-ring
    /// triangle neighborhood of `affected_verts`, leaving all other vertices untouched.
    ///
    /// Returns the number of vertices whose normals were recomputed.
    pub fn recompute_normals_incremental(&mut self, affected_verts: &[usize]) -> usize {
        if affected_verts.is_empty() {
            self.last_recomputed_normals = 0;
            return 0;
        }
        let nv = self.positions.len();
        let mut dirty_verts: BTreeSet<usize> = BTreeSet::new();

        for &vi in affected_verts {
            if vi >= nv {
                continue;
            }
            dirty_verts.insert(vi);
            for &ti in &self.vert_tris[vi] {
                let [a, b, c] = self.triangles[ti as usize];
                dirty_verts.insert(a as usize);
                dirty_verts.insert(b as usize);
                dirty_verts.insert(c as usize);
            }
        }

        for &vi in &dirty_verts {
            let mut sum = [0.0f32; 3];
            for &ti in &self.vert_tris[vi] {
                let [a, b, c] = self.triangles[ti as usize];
                let fn_area = face_normal_area(
                    self.positions[a as usize],
                    self.positions[b as usize],
                    self.positions[c as usize],
                );
                sum = add3(sum, fn_area);
            }
            self.normals[vi] = normalize_or(sum, self.normals[vi]);
        }

        self.last_recomputed_normals = dirty_verts.len();
        dirty_verts.len()
    }

    /// Apply a single sculpting brush dab at `center` (with optional drag `delta`
    /// used by [`BrushKind::Grab`]) and incrementally recompute affected normals.
    ///
    /// Symmetry passes are evaluated against the pre-dab vertex positions and
    /// summed cleanly so overlapping footprints across symmetry planes remain
    /// perfectly symmetric.
    pub fn apply_dab(
        &mut self,
        center: [f32; 3],
        delta: [f32; 3],
        params: &BrushParams,
    ) -> DabResult {
        if !params.radius.is_finite()
            || params.radius <= 0.0
            || !params.strength.is_finite()
            || params.strength.abs() <= 0.0
        {
            self.last_recomputed_normals = 0;
            return DabResult::default();
        }

        let nv = self.positions.len();
        let pre_pos = self.positions.clone();
        let pre_nrm = self.normals.clone();
        let mut accum_disp = vec![[0.0f32; 3]; nv];
        let mut touched = vec![false; nv];

        let sign = if params.invert { -1.0f32 } else { 1.0f32 };
        let radius = params.radius;
        let strength = params.strength;
        let clamped_s = strength.clamp(0.0, 1.0);

        for signs in params.symmetry.mirror_signs() {
            let m_center = SymmetryFlags::mirror_vec(center, signs);
            let m_delta = SymmetryFlags::mirror_vec(delta, signs);

            // Collect vertices inside the mirrored brush sphere with falloff weights.
            let mut in_brush: Vec<(usize, f32)> = Vec::new();
            for i in 0..nv {
                let d = len3(sub3(pre_pos[i], m_center));
                let w = params.falloff.evaluate(d, radius);
                if w > 0.0 {
                    in_brush.push((i, w));
                }
            }
            if in_brush.is_empty() {
                continue;
            }

            match params.kind {
                BrushKind::Draw => {
                    let avg_n = weighted_avg_normal(&in_brush, &pre_nrm, m_center);
                    let scale = sign * strength * radius * 0.25;
                    for &(i, w) in &in_brush {
                        accum_disp[i] = add3(accum_disp[i], mul3(avg_n, w * scale));
                        touched[i] = true;
                    }
                }
                BrushKind::Clay => {
                    let avg_n = weighted_avg_normal(&in_brush, &pre_nrm, m_center);
                    let mut w_sum = 0.0f32;
                    let mut avg_p = [0.0f32; 3];
                    for &(i, w) in &in_brush {
                        avg_p = add3(avg_p, mul3(pre_pos[i], w));
                        w_sum += w;
                    }
                    let plane_origin = if w_sum > 1e-12 {
                        mul3(avg_p, 1.0 / w_sum)
                    } else {
                        m_center
                    };
                    let plane_offset = sign * strength * radius * 0.15;
                    let target_plane = add3(plane_origin, mul3(avg_n, plane_offset));
                    for &(i, w) in &in_brush {
                        let signed_dist = dot3(sub3(target_plane, pre_pos[i]), avg_n);
                        let move_n = signed_dist * w * clamped_s;
                        accum_disp[i] = add3(accum_disp[i], mul3(avg_n, move_n));
                        touched[i] = true;
                    }
                }
                BrushKind::Smooth => {
                    for &(i, w) in &in_brush {
                        let nbs = &self.neighbors[i];
                        if nbs.is_empty() {
                            continue;
                        }
                        let mut avg_nb = [0.0f32; 3];
                        for &nb in nbs {
                            avg_nb = add3(avg_nb, pre_pos[nb as usize]);
                        }
                        avg_nb = mul3(avg_nb, 1.0 / nbs.len() as f32);
                        let laplacian = sub3(avg_nb, pre_pos[i]);
                        let factor = sign * w * clamped_s;
                        accum_disp[i] = add3(accum_disp[i], mul3(laplacian, factor));
                        touched[i] = true;
                    }
                }
                BrushKind::Inflate => {
                    let scale = sign * strength * radius * 0.25;
                    for &(i, w) in &in_brush {
                        let n = pre_nrm[i];
                        accum_disp[i] = add3(accum_disp[i], mul3(n, w * scale));
                        touched[i] = true;
                    }
                }
                BrushKind::Pinch => {
                    for &(i, w) in &in_brush {
                        let to_center = sub3(m_center, pre_pos[i]);
                        let factor = sign * w * clamped_s * 0.5;
                        accum_disp[i] = add3(accum_disp[i], mul3(to_center, factor));
                        touched[i] = true;
                    }
                }
                BrushKind::Grab => {
                    for &(i, w) in &in_brush {
                        let factor = sign * w * clamped_s;
                        accum_disp[i] = add3(accum_disp[i], mul3(m_delta, factor));
                        touched[i] = true;
                    }
                }
            }
        }

        let mut affected_verts = Vec::new();
        for i in 0..nv {
            if touched[i] {
                self.positions[i] = add3(pre_pos[i], accum_disp[i]);
                affected_verts.push(i);
            }
        }

        let recomputed_normals = self.recompute_normals_incremental(&affected_verts);
        DabResult {
            affected_verts,
            recomputed_normals,
        }
    }
}

/// Compact per-stroke undo record storing only modified vertices.
#[derive(Clone, Debug, PartialEq)]
pub struct StrokePatch {
    pub before: Vec<(usize, [f32; 3])>,
    pub after: Vec<(usize, [f32; 3])>,
}

/// Active stateful Grab session capturing initial vertex footprints per mirror pass.
#[derive(Clone, Debug)]
struct GrabSession {
    params: BrushParams,
    /// Per mirror pass: `(signs, Vec<(vert_idx, falloff_weight)>)`.
    passes: Vec<([f32; 3], Vec<(usize, f32)>)>,
    /// Pre-grab positions for all captured vertices.
    start_positions: BTreeMap<usize, [f32; 3]>,
}

/// Non-destructive sculpting engine wrapping a [`SculptMesh`] with incremental
/// stroke undo/redo and stateful Grab drag sessions.
#[derive(Clone, Debug)]
pub struct SculptEngine {
    mesh: SculptMesh,
    active_stroke: Option<BTreeMap<usize, [f32; 3]>>,
    active_grab: Option<GrabSession>,
    undo_stack: Vec<StrokePatch>,
    redo_stack: Vec<StrokePatch>,
}

impl SculptEngine {
    pub fn new(positions: Vec<[f32; 3]>, triangles: Vec<[u32; 3]>) -> Self {
        Self {
            mesh: SculptMesh::new(positions, triangles),
            active_stroke: None,
            active_grab: None,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
        }
    }

    #[inline]
    pub fn mesh(&self) -> &SculptMesh {
        &self.mesh
    }

    #[inline]
    pub fn mesh_mut(&mut self) -> &mut SculptMesh {
        &mut self.mesh
    }

    #[inline]
    pub fn undo_len(&self) -> usize {
        self.undo_stack.len()
    }

    #[inline]
    pub fn redo_len(&self) -> usize {
        self.redo_stack.len()
    }

    /// Begin recording a multi-dab stroke for single-step undo.
    pub fn begin_stroke(&mut self) {
        if self.active_stroke.is_none() {
            self.active_stroke = Some(BTreeMap::new());
        }
    }

    /// Apply a sculpting dab. If a stroke is active, pre-stroke positions are
    /// recorded incrementally; otherwise this dab forms its own atomic undo step.
    pub fn dab(&mut self, center: [f32; 3], delta: [f32; 3], params: &BrushParams) -> DabResult {
        let standalone = self.active_stroke.is_none();
        if standalone {
            self.begin_stroke();
        }

        // Snapshot pre-dab positions for any vertex that could be affected.
        let pre = self.mesh.positions.clone();
        let res = self.mesh.apply_dab(center, delta, params);

        if let Some(ref mut map) = self.active_stroke {
            for &vi in &res.affected_verts {
                map.entry(vi).or_insert(pre[vi]);
            }
        }

        if standalone {
            self.end_stroke();
        }
        res
    }

    /// Finalize the active stroke and push a compact [`StrokePatch`] onto the undo stack.
    pub fn end_stroke(&mut self) -> bool {
        let Some(before_map) = self.active_stroke.take() else {
            return false;
        };
        if before_map.is_empty() {
            return false;
        }
        let mut before = Vec::with_capacity(before_map.len());
        let mut after = Vec::with_capacity(before_map.len());
        for (vi, orig) in before_map {
            before.push((vi, orig));
            after.push((vi, self.mesh.positions[vi]));
        }
        self.undo_stack.push(StrokePatch { before, after });
        self.redo_stack.clear();
        true
    }

    /// Begin a stateful Grab stroke, capturing the footprint at `start_center`.
    pub fn begin_grab(&mut self, start_center: [f32; 3], params: BrushParams) {
        self.begin_stroke();
        let mut passes = Vec::new();
        let mut start_positions = BTreeMap::new();
        for signs in params.symmetry.mirror_signs() {
            let mc = SymmetryFlags::mirror_vec(start_center, signs);
            let mut captured = Vec::new();
            for (i, &p) in self.mesh.positions.iter().enumerate() {
                let w = params.falloff.evaluate(len3(sub3(p, mc)), params.radius);
                if w > 0.0 {
                    captured.push((i, w));
                    start_positions.entry(i).or_insert(p);
                }
            }
            if !captured.is_empty() {
                passes.push((signs, captured));
            }
        }
        if let Some(ref mut map) = self.active_stroke {
            for (&vi, &pos) in &start_positions {
                map.entry(vi).or_insert(pos);
            }
        }
        self.active_grab = Some(GrabSession {
            params,
            passes,
            start_positions,
        });
    }

    /// Update the active Grab stroke with the cumulative drag offset `total_delta`
    /// from the grab origin, incrementally recomputing normals.
    pub fn update_grab(&mut self, total_delta: [f32; 3]) -> DabResult {
        let Some(ref grab) = self.active_grab else {
            return DabResult::default();
        };
        let sign = if grab.params.invert { -1.0f32 } else { 1.0f32 };
        let s = grab.params.strength.clamp(0.0, 1.0);
        let mut accum: BTreeMap<usize, [f32; 3]> = BTreeMap::new();
        for (signs, verts) in &grab.passes {
            let md = SymmetryFlags::mirror_vec(total_delta, *signs);
            for &(vi, w) in verts {
                let entry = accum.entry(vi).or_insert([0.0; 3]);
                *entry = add3(*entry, mul3(md, sign * w * s));
            }
        }
        let mut affected = Vec::with_capacity(grab.start_positions.len());
        for (&vi, &start_p) in &grab.start_positions {
            let disp = accum.get(&vi).copied().unwrap_or([0.0; 3]);
            self.mesh.positions[vi] = add3(start_p, disp);
            affected.push(vi);
        }
        let recomputed_normals = self.mesh.recompute_normals_incremental(&affected);
        DabResult {
            affected_verts: affected,
            recomputed_normals,
        }
    }

    /// Finish the active Grab stroke and commit its undo patch.
    pub fn end_grab(&mut self) -> bool {
        self.active_grab = None;
        self.end_stroke()
    }

    /// Undo the most recent stroke and incrementally recompute affected normals.
    pub fn undo(&mut self) -> bool {
        let Some(patch) = self.undo_stack.pop() else {
            return false;
        };
        let mut affected = Vec::with_capacity(patch.before.len());
        for &(vi, pos) in &patch.before {
            self.mesh.positions[vi] = pos;
            affected.push(vi);
        }
        self.mesh.recompute_normals_incremental(&affected);
        self.redo_stack.push(patch);
        true
    }

    /// Redo the most recently undone stroke and incrementally recompute affected normals.
    pub fn redo(&mut self) -> bool {
        let Some(patch) = self.redo_stack.pop() else {
            return false;
        };
        let mut affected = Vec::with_capacity(patch.after.len());
        for &(vi, pos) in &patch.after {
            self.mesh.positions[vi] = pos;
            affected.push(vi);
        }
        self.mesh.recompute_normals_incremental(&affected);
        self.undo_stack.push(patch);
        true
    }
}

// ---------------------------------------------------------------- math helpers

#[inline]
fn add3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

#[inline]
fn sub3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[inline]
fn mul3(a: [f32; 3], s: f32) -> [f32; 3] {
    [a[0] * s, a[1] * s, a[2] * s]
}

#[inline]
fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
fn cross3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[inline]
fn len3(a: [f32; 3]) -> f32 {
    dot3(a, a).sqrt()
}

#[inline]
fn normalize_or(v: [f32; 3], fallback: [f32; 3]) -> [f32; 3] {
    let l = len3(v);
    if l > 1e-12 && l.is_finite() {
        [v[0] / l, v[1] / l, v[2] / l]
    } else {
        fallback
    }
}

#[inline]
fn face_normal_area(a: [f32; 3], b: [f32; 3], c: [f32; 3]) -> [f32; 3] {
    cross3(sub3(b, a), sub3(c, a))
}

fn weighted_avg_normal(
    in_brush: &[(usize, f32)],
    normals: &[[f32; 3]],
    fallback_dir: [f32; 3],
) -> [f32; 3] {
    let mut sum = [0.0f32; 3];
    for &(i, w) in in_brush {
        sum = add3(sum, mul3(normals[i], w));
    }
    normalize_or(sum, normalize_or(fallback_dir, [0.0, 0.0, 1.0]))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a flat subdivided grid in the XY plane (`z = 0`, normal `+Z`),
    /// centered at the origin with extent `[-half, half]^2`.
    fn make_grid(n: usize, half: f32) -> (Vec<[f32; 3]>, Vec<[u32; 3]>) {
        let side = n + 1;
        let mut verts = Vec::with_capacity(side * side);
        for iy in 0..side {
            let y = -half + (2.0 * half) * (iy as f32 / n as f32);
            for ix in 0..side {
                let x = -half + (2.0 * half) * (ix as f32 / n as f32);
                verts.push([x, y, 0.0]);
            }
        }
        let mut tris = Vec::with_capacity(n * n * 2);
        for iy in 0..n {
            for ix in 0..n {
                let v00 = (iy * side + ix) as u32;
                let v10 = (iy * side + ix + 1) as u32;
                let v01 = ((iy + 1) * side + ix) as u32;
                let v11 = ((iy + 1) * side + ix + 1) as u32;
                tris.push([v00, v10, v11]);
                tris.push([v00, v11, v01]);
            }
        }
        (verts, tris)
    }

    /// Build a symmetric octahedron-subdivided unit sphere for 3D normal/inflate tests.
    fn make_uv_sphere(rings: usize, segs: usize) -> (Vec<[f32; 3]>, Vec<[u32; 3]>) {
        let mut verts = Vec::new();
        let mut tris = Vec::new();
        verts.push([0.0, 0.0, 1.0]); // top pole = 0
        for r in 1..rings {
            let phi = std::f32::consts::PI * (r as f32 / rings as f32);
            let sp = phi.sin();
            let cp = phi.cos();
            for s in 0..segs {
                let theta = std::f32::consts::TAU * (s as f32 / segs as f32);
                verts.push([sp * theta.cos(), sp * theta.sin(), cp]);
            }
        }
        let bottom = verts.len() as u32;
        verts.push([0.0, 0.0, -1.0]);

        for s in 0..segs {
            let next = (s + 1) % segs;
            tris.push([0, 1 + s as u32, 1 + next as u32]);
        }
        for r in 0..(rings - 2) {
            let row0 = 1 + (r * segs) as u32;
            let row1 = 1 + ((r + 1) * segs) as u32;
            for s in 0..segs {
                let next = (s + 1) % segs;
                let a = row0 + s as u32;
                let b = row0 + next as u32;
                let c = row1 + s as u32;
                let d = row1 + next as u32;
                tris.push([a, c, d]);
                tris.push([a, d, b]);
            }
        }
        let last_row = 1 + ((rings - 2) * segs) as u32;
        for s in 0..segs {
            let next = (s + 1) % segs;
            tris.push([last_row + s as u32, bottom, last_row + next as u32]);
        }
        (verts, tris)
    }

    #[test]
    fn falloff_curves_bounds_and_monotonicity() {
        for curve in [FalloffCurve::Smoothstep, FalloffCurve::Cubic, FalloffCurve::Linear] {
            assert_eq!(curve.evaluate(0.0, 2.0), 1.0);
            assert_eq!(curve.evaluate(2.0, 2.0), 0.0);
            assert_eq!(curve.evaluate(3.0, 2.0), 0.0);
            assert_eq!(curve.evaluate(0.5, 0.0), 0.0);
            let mut prev = 1.0f32;
            for k in 1..=20 {
                let d = (k as f32 / 20.0) * 2.0;
                let w = curve.evaluate(d, 2.0);
                assert!(w <= prev + 1e-6 && w >= 0.0 && w <= 1.0);
                prev = w;
            }
        }
        // Smoothstep at midpoint is exactly 0.5; Cubic at midpoint is 0.125.
        assert!((FalloffCurve::Smoothstep.evaluate(1.0, 2.0) - 0.5).abs() < 1e-6);
        assert!((FalloffCurve::Cubic.evaluate(1.0, 2.0) - 0.125).abs() < 1e-6);
    }

    #[test]
    fn draw_brush_displaces_along_normal_and_invert_carves() {
        let (verts, tris) = make_grid(12, 2.0);
        let mut mesh = SculptMesh::new(verts, tris);
        let center_idx = 6 * 13 + 6; // (0, 0, 0)

        let draw = BrushParams::new(BrushKind::Draw, 0.8, 0.8).with_falloff(FalloffCurve::Smoothstep);
        let res = mesh.apply_dab([0.0, 0.0, 0.0], [0.0; 3], &draw);
        assert!(!res.affected_verts.is_empty());
        let z_raised = mesh.positions()[center_idx][2];
        assert!(z_raised > 0.1, "Draw should raise center along +Z, got {z_raised}");
        // Far corner outside brush radius must be untouched.
        assert_eq!(mesh.positions()[0], mesh.base_positions()[0]);

        // Inverted Draw carves back down below the raised height.
        let carve = draw.with_invert(true);
        mesh.apply_dab([0.0, 0.0, z_raised], [0.0; 3], &carve);
        assert!(mesh.positions()[center_idx][2] < z_raised);
    }

    #[test]
    fn clay_smooth_inflate_pinch_and_grab_brushes() {
        // 1. Clay flattens a spike toward a raised plane.
        let (mut verts, tris) = make_grid(10, 2.0);
        let center_idx = 5 * 11 + 5;
        verts[center_idx][2] = 0.9; // sharp spike
        let mut clay_mesh = SculptMesh::new(verts.clone(), tris.clone());
        let clay = BrushParams::new(BrushKind::Clay, 1.0, 0.9);
        clay_mesh.apply_dab([0.0, 0.0, 0.0], [0.0; 3], &clay);
        assert!(
            clay_mesh.positions()[center_idx][2] < 0.9,
            "Clay should level a tall spike toward the footprint plane"
        );

        // 2. Smooth relaxes the spike toward its 1-ring neighbors.
        let mut smooth_mesh = SculptMesh::new(verts, tris.clone());
        let smooth = BrushParams::new(BrushKind::Smooth, 1.0, 0.8);
        smooth_mesh.apply_dab([0.0, 0.0, 0.5], [0.0; 3], &smooth);
        assert!(
            smooth_mesh.positions()[center_idx][2] < 0.5,
            "Smooth should relax the central spike"
        );

        // 3. Inflate expands a sphere radially outward along each vertex's own normal.
        let (s_verts, s_tris) = make_uv_sphere(12, 24);
        let mut inflate_mesh = SculptMesh::new(s_verts, s_tris);
        let inflate = BrushParams::new(BrushKind::Inflate, 2.5, 0.6);
        inflate_mesh.apply_dab([0.0, 0.0, 0.0], [0.0; 3], &inflate);
        let avg_r: f32 = inflate_mesh
            .positions()
            .iter()
            .map(|&p| len3(p))
            .sum::<f32>()
            / inflate_mesh.positions().len() as f32;
        assert!(avg_r > 1.05, "Inflate should expand unit sphere radially, got avg_r={avg_r}");

        // 4. Pinch pulls nearby vertices closer to the brush center.
        let (g_verts, g_tris) = make_grid(10, 2.0);
        let mut pinch_mesh = SculptMesh::new(g_verts.clone(), g_tris.clone());
        let nb_idx = 5 * 11 + 6; // (0.4, 0, 0)
        let before_dist = len3(pinch_mesh.positions()[nb_idx]);
        let pinch = BrushParams::new(BrushKind::Pinch, 1.0, 0.8);
        pinch_mesh.apply_dab([0.0, 0.0, 0.0], [0.0; 3], &pinch);
        let after_dist = len3(pinch_mesh.positions()[nb_idx]);
        assert!(
            after_dist < before_dist - 1e-3,
            "Pinch should pull neighbor closer: {before_dist} -> {after_dist}"
        );

        // 5. Grab translates captured vertices along drag delta with smooth falloff.
        let mut engine = SculptEngine::new(g_verts, g_tris);
        let grab = BrushParams::new(BrushKind::Grab, 0.8, 1.0).with_falloff(FalloffCurve::Cubic);
        engine.begin_grab([0.0, 0.0, 0.0], grab);
        engine.update_grab([0.25, -0.15, 0.4]);
        engine.end_grab();
        let moved = engine.mesh().positions()[center_idx];
        assert!((moved[0] - 0.25).abs() < 1e-5);
        assert!((moved[1] + 0.15).abs() < 1e-5);
        assert!((moved[2] - 0.4).abs() < 1e-5);
    }

    #[test]
    fn xyz_mirror_symmetry_produces_symmetric_displacement() {
        // 3D sphere centered at origin: sculpt at (+0.6, +0.5, +0.62) with XYZ symmetry.
        let (verts, tris) = make_uv_sphere(16, 32);
        let mut mesh = SculptMesh::new(verts, tris);
        let params = BrushParams::new(BrushKind::Draw, 0.5, 0.8)
            .with_symmetry(SymmetryFlags::ALL);
        let res = mesh.apply_dab([0.6, 0.5, 0.62], [0.0; 3], &params);
        assert!(!res.affected_verts.is_empty());

        // Verify that vertices in all 8 octants were displaced symmetrically.
        let mut octants_hit = [false; 8];
        for &vi in &res.affected_verts {
            let p = mesh.base_positions()[vi];
            let disp = len3(mesh.displacement(vi));
            if disp > 1e-4 {
                let bits = ((p[0] >= 0.0) as usize)
                    | (((p[1] >= 0.0) as usize) << 1)
                    | (((p[2] >= 0.0) as usize) << 2);
                octants_hit[bits] = true;
            }
        }
        assert!(
            octants_hit.iter().all(|&h| h),
            "XYZ symmetry must displace vertices in all 8 octants: {octants_hit:?}"
        );

        // Also test exact X-mirror symmetry on a flat grid.
        let (g_verts, g_tris) = make_grid(12, 2.0);
        let mut g_mesh = SculptMesh::new(g_verts, g_tris);
        let x_sym = BrushParams::new(BrushKind::Draw, 0.7, 0.7).with_symmetry(SymmetryFlags::X);
        g_mesh.apply_dab([0.8, 0.0, 0.0], [0.0; 3], &x_sym);
        let side = 13;
        for iy in 0..side {
            for ix in 0..side {
                let left = iy * side + ix;
                let right = iy * side + (side - 1 - ix);
                let zl = g_mesh.positions()[left][2];
                let zr = g_mesh.positions()[right][2];
                assert!(
                    (zl - zr).abs() < 1e-5,
                    "X symmetry mismatch at ({ix},{iy}): {zl} vs {zr}"
                );
            }
        }
    }

    #[test]
    fn incremental_normal_recomputation_matches_full_and_stays_local() {
        let (verts, tris) = make_grid(20, 4.0);
        let total_verts = verts.len();
        let mut mesh = SculptMesh::new(verts, tris);

        // Small local dab at center: should recompute far fewer than all vertices.
        let params = BrushParams::new(BrushKind::Draw, 0.6, 0.9);
        let res = mesh.apply_dab([0.0, 0.0, 0.0], [0.0; 3], &params);
        assert!(res.recomputed_normals > 0);
        assert!(
            res.recomputed_normals < total_verts / 4,
            "Incremental normal update should stay local: updated {} of {}",
            res.recomputed_normals,
            total_verts
        );

        // Compare incrementally updated normals against a full recomputation.
        let incremental_normals = mesh.normals().to_vec();
        mesh.recompute_all_normals();
        for (i, (inc, full)) in incremental_normals
            .iter()
            .zip(mesh.normals().iter())
            .enumerate()
        {
            let diff = len3(sub3(*inc, *full));
            assert!(
                diff < 1e-5,
                "Normal mismatch at vertex {i}: inc={inc:?} vs full={full:?}"
            );
        }
    }

    #[test]
    fn non_destructive_undo_redo_and_reset_to_base() {
        let (verts, tris) = make_grid(8, 2.0);
        let original = verts.clone();
        let mut engine = SculptEngine::new(verts, tris);
        let params = BrushParams::new(BrushKind::Draw, 0.9, 0.8);

        engine.begin_stroke();
        engine.dab([0.0, 0.0, 0.0], [0.0; 3], &params);
        engine.dab([0.2, 0.0, 0.0], [0.0; 3], &params);
        assert!(engine.end_stroke());
        assert_eq!(engine.undo_len(), 1);

        let sculpted = engine.mesh().positions().to_vec();
        assert_ne!(sculpted, original);

        assert!(engine.undo());
        assert_eq!(engine.mesh().positions(), original.as_slice());
        assert_eq!(engine.redo_len(), 1);

        assert!(engine.redo());
        assert_eq!(engine.mesh().positions(), sculpted.as_slice());

        engine.mesh_mut().reset_to_base();
        assert_eq!(engine.mesh().positions(), original.as_slice());
    }
}
