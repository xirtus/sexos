// SPDX-License-Identifier: GPL-3.0-only
//! Garland–Heckbert Quadric Error Metric (QEM) Mesh Decimator & LOD Chain Generator.
//!
//! Pure-Rust, zero-dependency mesh simplification pipeline for Polyamour:
//! - Symmetric 4×4 error quadrics (`Quadric`, stored in `f64` for numerical stability)
//!   accumulated from incident face planes per vertex.
//! - Boundary-edge and UV-seam perpendicular constraint planes weighted by
//!   `boundary_weight` to preserve silhouettes, open borders, and UV seams.
//! - Manifold link-condition check and flipped-normal / degenerate-triangle guard
//!   prior to every edge contraction.
//! - Automatic `LOD0..LOD3` chain generator (`LodChain`, `LodLevel`) with
//!   100% / 50% / 25% / 10% triangle budgets and screen-space switch thresholds.

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap, HashSet};

use sex_3d::math::{Vec2, Vec3};
use sex_3d::mesh::{Face, Mesh};

/// Indexed triangle mesh representation used by QEM decimation and LOD generation.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LodMesh {
    pub positions: Vec<Vec3>,
    pub triangles: Vec<[u32; 3]>,
    /// Optional per-vertex UV coordinates (either empty or `uvs.len() == positions.len()`).
    pub uvs: Vec<Vec2>,
    /// Optional explicit UV seam edges stored as `(min_v, max_v)` vertex pairs.
    pub seam_edges: Vec<(u32, u32)>,
}

impl LodMesh {
    /// Construct a new `LodMesh` from vertex positions and triangle indices.
    pub fn new(positions: Vec<Vec3>, triangles: Vec<[u32; 3]>) -> Self {
        Self {
            positions,
            triangles,
            uvs: Vec::new(),
            seam_edges: Vec::new(),
        }
    }

    /// Construct a `LodMesh` with per-vertex UV coordinates.
    pub fn with_uvs(positions: Vec<Vec3>, triangles: Vec<[u32; 3]>, uvs: Vec<Vec2>) -> Self {
        Self {
            positions,
            triangles,
            uvs,
            seam_edges: Vec::new(),
        }
    }

    /// Convert a `sex_3d::mesh::Mesh` into a triangulated `LodMesh` (fan-triangulating n-gons).
    ///
    /// UVs live on face corners in `sex_3d` but per vertex here, so a position whose corners
    /// carry different UVs (a UV seam) is split into one vertex per distinct UV. Seam edges
    /// are carried over to every split copy of the edge.
    pub fn from_sex3d(mesh: &Mesh) -> Self {
        let has_any_uv = mesh
            .faces
            .iter()
            .any(|f| f.verts.len() >= 3 && f.uvs.len() == f.verts.len());
        let mut positions = Vec::new();
        let mut uvs = Vec::new();
        let mut original = Vec::new();
        let mut index: HashMap<(u32, u32, u32), u32> = HashMap::new();
        let mut triangles = Vec::new();

        for face in &mesh.faces {
            if face.verts.len() < 3 {
                continue;
            }
            let face_uvs = face.uvs.len() == face.verts.len();
            let corner: Vec<u32> = face
                .verts
                .iter()
                .enumerate()
                .map(|(k, &vi)| {
                    if !has_any_uv {
                        return vi;
                    }
                    let uv = if face_uvs { face.uvs[k] } else { Vec2::ZERO };
                    *index.entry((vi, uv.x.to_bits(), uv.y.to_bits())).or_insert_with(|| {
                        positions.push(mesh.positions[vi as usize]);
                        uvs.push(uv);
                        original.push(vi);
                        (positions.len() - 1) as u32
                    })
                })
                .collect();
            for i in 1..(corner.len() - 1) {
                triangles.push([corner[0], corner[i], corner[i + 1]]);
            }
        }

        if !has_any_uv {
            let seam_edges = mesh
                .seams
                .iter()
                .map(|&(a, b)| canonical_edge(a, b))
                .collect();
            return Self {
                positions: mesh.positions.clone(),
                triangles,
                uvs: Vec::new(),
                seam_edges,
            };
        }

        let seams: HashSet<(u32, u32)> =
            mesh.seams.iter().map(|&(a, b)| canonical_edge(a, b)).collect();
        let mut seam_edges = Vec::new();
        let mut seen = HashSet::new();
        for t in &triangles {
            for (a, b) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
                let e = canonical_edge(a, b);
                if seams.contains(&canonical_edge(original[a as usize], original[b as usize]))
                    && seen.insert(e)
                {
                    seam_edges.push(e);
                }
            }
        }

        Self {
            positions,
            triangles,
            uvs,
            seam_edges,
        }
    }

    /// Convert this `LodMesh` back into a `sex_3d::mesh::Mesh`.
    pub fn to_sex3d(&self) -> Mesh {
        let mut mesh = Mesh {
            positions: self.positions.clone(),
            ..Default::default()
        };
        let has_uvs = self.uvs.len() == self.positions.len() && !self.uvs.is_empty();
        for &[i0, i1, i2] in &self.triangles {
            let mut face = Face::new(vec![i0, i1, i2]);
            if has_uvs {
                face.uvs = vec![
                    self.uvs[i0 as usize],
                    self.uvs[i1 as usize],
                    self.uvs[i2 as usize],
                ];
            }
            mesh.faces.push(face);
        }
        for &(a, b) in &self.seam_edges {
            mesh.seams.insert(canonical_edge(a, b));
        }
        mesh
    }

    /// Number of triangles in the mesh.
    #[inline]
    pub fn triangle_count(&self) -> usize {
        self.triangles.len()
    }

    /// Number of vertices in the mesh.
    #[inline]
    pub fn vertex_count(&self) -> usize {
        self.positions.len()
    }

    /// Verify that all triangle indices are in bounds and non-degenerate (distinct vertices).
    pub fn has_valid_indices(&self) -> bool {
        let n = self.positions.len() as u32;
        self.triangles
            .iter()
            .all(|&[a, b, c]| a < n && b < n && c < n && a != b && b != c && a != c)
    }
}

/// Symmetric 4×4 Garland–Heckbert error quadric stored as 10 unique upper-triangular `f64` values:
/// `[a00, a01, a02, a03, a11, a12, a13, a22, a23, a33]`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Quadric {
    pub data: [f64; 10],
}

impl Quadric {
    /// Zero quadric.
    pub const ZERO: Self = Self { data: [0.0; 10] };

    /// Construct the fundamental error quadric `p * p^T` for plane `a*x + b*y + c*z + d = 0`.
    #[inline]
    pub fn from_plane(a: f64, b: f64, c: f64, d: f64) -> Self {
        Self {
            data: [
                a * a,
                a * b,
                a * c,
                a * d,
                b * b,
                b * c,
                b * d,
                c * c,
                c * d,
                d * d,
            ],
        }
    }

    /// Add two symmetric quadrics component-wise.
    #[inline]
    pub fn add(&self, other: &Self) -> Self {
        let mut out = [0.0; 10];
        for i in 0..10 {
            out[i] = self.data[i] + other.data[i];
        }
        Self { data: out }
    }

    /// Add `other` into `self` in place.
    #[inline]
    pub fn add_assign(&mut self, other: &Self) {
        for i in 0..10 {
            self.data[i] += other.data[i];
        }
    }

    /// Scale all quadric coefficients by a non-negative weight.
    #[inline]
    pub fn scaled(&self, weight: f64) -> Self {
        let mut out = [0.0; 10];
        for i in 0..10 {
            out[i] = self.data[i] * weight;
        }
        Self { data: out }
    }

    /// Evaluate the quadratic error `v^T Q v` at 3D point `p` (clamped to `>= 0.0`).
    #[inline]
    pub fn evaluate(&self, p: [f64; 3]) -> f64 {
        let (x, y, z) = (p[0], p[1], p[2]);
        let q = &self.data;
        let err = q[0] * x * x
            + 2.0 * q[1] * x * y
            + 2.0 * q[2] * x * z
            + 2.0 * q[3] * x
            + q[4] * y * y
            + 2.0 * q[5] * y * z
            + 2.0 * q[6] * y
            + q[7] * z * z
            + 2.0 * q[8] * z
            + q[9];
        err.max(0.0)
    }

    /// Solve for the optimal contraction target position `v_opt` minimizing `v^T Q v`.
    ///
    /// Solves the 3×3 linear system `A * v = -b` when well-conditioned; otherwise falls back
    /// to the minimum-error point among `{v0, v1, midpoint(v0, v1)}`.
    pub fn optimal_position(&self, v0: [f64; 3], v1: [f64; 3]) -> ([f64; 3], f64) {
        let mid = [
            0.5 * (v0[0] + v1[0]),
            0.5 * (v0[1] + v1[1]),
            0.5 * (v0[2] + v1[2]),
        ];

        let mut best_pos = v0;
        let mut best_err = self.evaluate(v0);

        let e1 = self.evaluate(v1);
        if e1 < best_err {
            best_err = e1;
            best_pos = v1;
        }

        let em = self.evaluate(mid);
        if em < best_err {
            best_err = em;
            best_pos = mid;
        }

        let q = &self.data;
        let m00 = q[0];
        let m01 = q[1];
        let m02 = q[2];
        let m11 = q[4];
        let m12 = q[5];
        let m22 = q[7];

        let c00 = m11 * m22 - m12 * m12;
        let c01 = m12 * m02 - m01 * m22;
        let c02 = m01 * m12 - m11 * m02;
        let det = m00 * c00 + m01 * c01 + m02 * c02;

        if det.abs() > 1e-10 {
            let c11 = m00 * m22 - m02 * m02;
            let c12 = m01 * m02 - m00 * m12;
            let c22 = m00 * m11 - m01 * m01;
            let b0 = -q[3];
            let b1 = -q[6];
            let b2 = -q[8];
            let inv_det = 1.0 / det;
            let opt = [
                (c00 * b0 + c01 * b1 + c02 * b2) * inv_det,
                (c01 * b0 + c11 * b1 + c12 * b2) * inv_det,
                (c02 * b0 + c12 * b1 + c22 * b2) * inv_det,
            ];

            if opt[0].is_finite() && opt[1].is_finite() && opt[2].is_finite() {
                let edge_len_sq = dist_sq_f64(v0, v1).max(1e-12);
                let dist_mid_sq = dist_sq_f64(opt, mid);
                // Guard against ill-conditioned quadrics shooting the vertex far away.
                if dist_mid_sq <= 16.0 * edge_len_sq {
                    let e_opt = self.evaluate(opt);
                    if e_opt < best_err {
                        best_err = e_opt;
                        best_pos = opt;
                    }
                }
            }
        }

        (best_pos, best_err)
    }
}

/// Configuration for [`decimate_qem`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DecimateConfig {
    /// Target number of triangles to stop at (decimation stops when `triangles <= target_triangles`).
    pub target_triangles: usize,
    /// Maximum allowed quadric error per contraction (`f64::INFINITY` for budget-only stopping).
    pub max_error: f64,
    /// Penalty weight applied to perpendicular boundary/seam constraint planes.
    /// Higher values preserve silhouettes, open borders, and UV seams more strictly.
    pub boundary_weight: f64,
    /// Minimum dot product between old and new face unit normals to allow a collapse
    /// (prevents normal flips and sharp foldovers).
    pub min_normal_dot: f32,
    /// If `true`, edges listed in `LodMesh::seam_edges` also receive boundary penalty planes.
    pub preserve_uv_seams: bool,
}

impl Default for DecimateConfig {
    fn default() -> Self {
        Self {
            target_triangles: 0,
            max_error: f64::INFINITY,
            boundary_weight: 100.0,
            min_normal_dot: 0.2,
            preserve_uv_seams: true,
        }
    }
}

/// Output of [`decimate_qem`].
#[derive(Clone, Debug, PartialEq)]
pub struct DecimateResult {
    pub mesh: LodMesh,
    pub collapses_performed: usize,
    pub max_error_reached: f64,
}

/// Priority queue candidate for an edge collapse `(u, v)`.
#[derive(Clone, Copy, Debug)]
struct CollapseCandidate {
    cost: f64,
    u: u32,
    v: u32,
    ver_u: u32,
    ver_v: u32,
    target: [f64; 3],
}

impl PartialEq for CollapseCandidate {
    fn eq(&self, other: &Self) -> bool {
        self.cost.to_bits() == other.cost.to_bits()
            && self.u == other.u
            && self.v == other.v
            && self.ver_u == other.ver_u
            && self.ver_v == other.ver_v
    }
}

impl Eq for CollapseCandidate {}

impl PartialOrd for CollapseCandidate {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for CollapseCandidate {
    fn cmp(&self, other: &Self) -> Ordering {
        // Min-heap ordering: smaller cost has higher priority.
        other
            .cost
            .total_cmp(&self.cost)
            .then_with(|| other.u.cmp(&self.u))
            .then_with(|| other.v.cmp(&self.v))
    }
}

/// Decimate a triangle mesh using the Garland–Heckbert Quadric Error Metric (QEM).
///
/// Iteratively collapses the lowest-cost manifold-safe edge until either:
/// - the live triangle count is `<= config.target_triangles`,
/// - the next edge collapse error exceeds `config.max_error`, or
/// - no manifold-safe, non-flipping edge collapses remain.
pub fn decimate_qem(mesh: &LodMesh, config: &DecimateConfig) -> DecimateResult {
    let orig_tri_count = mesh.triangles.len();
    if orig_tri_count == 0 || orig_tri_count <= config.target_triangles {
        return DecimateResult {
            mesh: mesh.clone(),
            collapses_performed: 0,
            max_error_reached: 0.0,
        };
    }

    let n_verts = mesh.positions.len();
    let has_uvs = mesh.uvs.len() == n_verts && !mesh.uvs.is_empty();

    let mut positions: Vec<[f64; 3]> = mesh
        .positions
        .iter()
        .map(|p| [p.x as f64, p.y as f64, p.z as f64])
        .collect();
    let mut uvs: Vec<Vec2> = if has_uvs {
        mesh.uvs.clone()
    } else {
        Vec::new()
    };
    let mut tris: Vec<[u32; 3]> = mesh.triangles.clone();
    let mut alive_tri = vec![true; tris.len()];
    let mut alive_vert = vec![true; n_verts];
    let mut vert_version = vec![0u32; n_verts];
    let mut vert_tris: Vec<Vec<usize>> = vec![Vec::new(); n_verts];
    let mut quadrics = vec![Quadric::ZERO; n_verts];

    // Step 1: Build vertex-triangle incidence, edge counts, and face-plane quadrics.
    let mut edge_faces: HashMap<(u32, u32), Vec<usize>> = HashMap::new();
    let mut live_tri_count = 0usize;

    for (ti, &[i0, i1, i2]) in tris.iter().enumerate() {
        if i0 as usize >= n_verts
            || i1 as usize >= n_verts
            || i2 as usize >= n_verts
            || i0 == i1
            || i1 == i2
            || i0 == i2
        {
            alive_tri[ti] = false;
            continue;
        }
        live_tri_count += 1;
        vert_tris[i0 as usize].push(ti);
        vert_tris[i1 as usize].push(ti);
        vert_tris[i2 as usize].push(ti);

        edge_faces.entry(canonical_edge(i0, i1)).or_default().push(ti);
        edge_faces.entry(canonical_edge(i1, i2)).or_default().push(ti);
        edge_faces.entry(canonical_edge(i2, i0)).or_default().push(ti);

        if let Some((nx, ny, nz)) = tri_unit_normal_f64(positions[i0 as usize], positions[i1 as usize], positions[i2 as usize]) {
            let p0 = positions[i0 as usize];
            let d = -(nx * p0[0] + ny * p0[1] + nz * p0[2]);
            let q = Quadric::from_plane(nx, ny, nz, d);
            quadrics[i0 as usize].add_assign(&q);
            quadrics[i1 as usize].add_assign(&q);
            quadrics[i2 as usize].add_assign(&q);
        }
    }

    // Step 2: Detect boundary and UV seam edges and add perpendicular penalty planes.
    let seam_set: HashSet<(u32, u32)> = if config.preserve_uv_seams {
        mesh.seam_edges
            .iter()
            .map(|&(a, b)| canonical_edge(a, b))
            .collect()
    } else {
        HashSet::new()
    };

    let mut is_boundary = vec![false; n_verts];
    let boundary_weight = config.boundary_weight.max(0.0);

    for (&(u, v), faces) in &edge_faces {
        let edge_is_boundary = faces.len() == 1;
        let edge_is_seam = seam_set.contains(&(u, v));
        if edge_is_boundary || edge_is_seam {
            is_boundary[u as usize] = true;
            is_boundary[v as usize] = true;
            if boundary_weight > 0.0 {
                let pu = positions[u as usize];
                let pv = positions[v as usize];
                let edge_dir = sub_f64(pv, pu);
                for &ti in faces {
                    let [a, b, c] = tris[ti];
                    if let Some(fnorm) = tri_unit_normal_f64(
                        positions[a as usize],
                        positions[b as usize],
                        positions[c as usize],
                    ) {
                        let perp = cross_f64(edge_dir, [fnorm.0, fnorm.1, fnorm.2]);
                        let len = len_f64(perp);
                        if len > 1e-12 {
                            let bn = [perp[0] / len, perp[1] / len, perp[2] / len];
                            let d = -(bn[0] * pu[0] + bn[1] * pu[1] + bn[2] * pu[2]);
                            let bq = Quadric::from_plane(bn[0], bn[1], bn[2], d)
                                .scaled(boundary_weight);
                            quadrics[u as usize].add_assign(&bq);
                            quadrics[v as usize].add_assign(&bq);
                        }
                    }
                }
            }
        }
    }

    // Step 3: Populate initial min-heap with all unique edges.
    let mut heap: BinaryHeap<CollapseCandidate> = BinaryHeap::with_capacity(edge_faces.len());
    for &(u, v) in edge_faces.keys() {
        let cand = evaluate_edge_candidate(
            u,
            v,
            &positions,
            &quadrics,
            &is_boundary,
            &vert_version,
            boundary_weight,
        );
        heap.push(cand);
    }

    // Step 4: Greedily pop and collapse lowest-cost valid edges.
    let mut collapses_performed = 0usize;
    let mut max_error_reached = 0.0f64;

    while live_tri_count > config.target_triangles {
        let Some(cand) = heap.pop() else {
            break;
        };

        if cand.cost > config.max_error {
            break;
        }

        let u = cand.u as usize;
        let v = cand.v as usize;

        // Skip stale heap entries.
        if !alive_vert[u]
            || !alive_vert[v]
            || vert_version[u] != cand.ver_u
            || vert_version[v] != cand.ver_v
        {
            continue;
        }

        // Manifold link-condition check & boundary pinch check.
        if !passes_link_condition(
            cand.u,
            cand.v,
            &tris,
            &alive_tri,
            &vert_tris,
            &is_boundary,
        ) {
            continue;
        }

        // Flipped-normal and degeneracy guard.
        if !passes_normal_guard(
            cand.u,
            cand.v,
            cand.target,
            &positions,
            &tris,
            &alive_tri,
            &vert_tris,
            config.min_normal_dot as f64,
        ) {
            continue;
        }

        // Perform edge collapse: merge `v` into `u` at `cand.target`.
        let old_pu = positions[u];
        let old_pv = positions[v];

        if has_uvs {
            let edge = sub_f64(old_pv, old_pu);
            let edge_len_sq = dot_f64(edge, edge);
            let t = if edge_len_sq > 1e-12 {
                (dot_f64(sub_f64(cand.target, old_pu), edge) / edge_len_sq).clamp(0.0, 1.0) as f32
            } else {
                0.5
            };
            uvs[u] = uvs[u] * (1.0 - t) + uvs[v] * t;
        }

        positions[u] = cand.target;
        let merged_q = quadrics[u].add(&quadrics[v]);
        quadrics[u] = merged_q;
        is_boundary[u] = is_boundary[u] || is_boundary[v];
        alive_vert[v] = false;
        vert_version[u] = vert_version[u].wrapping_add(1);
        vert_version[v] = vert_version[v].wrapping_add(1);

        // Update incident triangles of `v`.
        let v_incident = std::mem::take(&mut vert_tris[v]);
        for ti in v_incident {
            if !alive_tri[ti] {
                continue;
            }
            let tri = tris[ti];
            if tri[0] == cand.u || tri[1] == cand.u || tri[2] == cand.u {
                // Shared triangle collapses away.
                alive_tri[ti] = false;
                live_tri_count -= 1;
            } else {
                // Redirect vertex `v` to `u`.
                let mut updated = tri;
                for idx in &mut updated {
                    if *idx == cand.v {
                        *idx = cand.u;
                    }
                }
                if updated[0] == updated[1] || updated[1] == updated[2] || updated[0] == updated[2]
                {
                    alive_tri[ti] = false;
                    live_tri_count -= 1;
                } else {
                    tris[ti] = updated;
                    vert_tris[u].push(ti);
                }
            }
        }

        // Prune dead triangles from `vert_tris[u]`.
        vert_tris[u].retain(|&ti| alive_tri[ti]);

        collapses_performed += 1;
        if cand.cost > max_error_reached {
            max_error_reached = cand.cost;
        }

        // Re-evaluate all edges incident to `u`.
        let mut neighbors: Vec<u32> = Vec::new();
        for &ti in &vert_tris[u] {
            for &vi in &tris[ti] {
                if vi != cand.u && alive_vert[vi as usize] && !neighbors.contains(&vi) {
                    neighbors.push(vi);
                }
            }
        }
        for w in neighbors {
            let (a, b) = canonical_edge(cand.u, w);
            let next_cand = evaluate_edge_candidate(
                a,
                b,
                &positions,
                &quadrics,
                &is_boundary,
                &vert_version,
                boundary_weight,
            );
            heap.push(next_cand);
        }
    }

    // Step 5: Compact surviving vertices and triangles.
    let mut remap = vec![u32::MAX; n_verts];
    let mut out_positions = Vec::new();
    let mut out_uvs = Vec::new();
    let mut out_tris = Vec::with_capacity(live_tri_count);

    for (ti, &tri) in tris.iter().enumerate() {
        if !alive_tri[ti] {
            continue;
        }
        let mut mapped = [0u32; 3];
        for k in 0..3 {
            let old_vi = tri[k] as usize;
            if remap[old_vi] == u32::MAX {
                let new_vi = out_positions.len() as u32;
                remap[old_vi] = new_vi;
                let p = positions[old_vi];
                out_positions.push(Vec3::new(p[0] as f32, p[1] as f32, p[2] as f32));
                if has_uvs {
                    out_uvs.push(uvs[old_vi]);
                }
            }
            mapped[k] = remap[old_vi];
        }
        if mapped[0] != mapped[1] && mapped[1] != mapped[2] && mapped[0] != mapped[2] {
            out_tris.push(mapped);
        }
    }

    let out_seams: Vec<(u32, u32)> = mesh
        .seam_edges
        .iter()
        .filter_map(|&(a, b)| {
            let na = *remap.get(a as usize)?;
            let nb = *remap.get(b as usize)?;
            if na != u32::MAX && nb != u32::MAX && na != nb {
                Some(canonical_edge(na, nb))
            } else {
                None
            }
        })
        .collect();

    DecimateResult {
        mesh: LodMesh {
            positions: out_positions,
            triangles: out_tris,
            uvs: out_uvs,
            seam_edges: out_seams,
        },
        collapses_performed,
        max_error_reached,
    }
}

/// Evaluate optimal contraction position and cost for edge `(u, v)`.
fn evaluate_edge_candidate(
    u: u32,
    v: u32,
    positions: &[[f64; 3]],
    quadrics: &[Quadric],
    is_boundary: &[bool],
    vert_version: &[u32],
    boundary_weight: f64,
) -> CollapseCandidate {
    let q_sum = quadrics[u as usize].add(&quadrics[v as usize]);
    let pu = positions[u as usize];
    let pv = positions[v as usize];
    let (mut target, mut cost) = q_sum.optimal_position(pu, pv);

    // If exactly one endpoint is on the boundary, prefer anchoring at the boundary vertex
    // when boundary preservation is enabled so silhouettes don't drift inward.
    let bu = is_boundary[u as usize];
    let bv = is_boundary[v as usize];
    if boundary_weight > 0.0 {
        if bu && !bv {
            target = pu;
            cost = q_sum.evaluate(pu) + boundary_weight * 1e-3;
        } else if bv && !bu {
            target = pv;
            cost = q_sum.evaluate(pv) + boundary_weight * 1e-3;
        }
    }

    CollapseCandidate {
        cost,
        u,
        v,
        ver_u: vert_version[u as usize],
        ver_v: vert_version[v as usize],
        target,
    }
}

/// Manifold link-condition check:
/// - Edge `(u, v)` must belong to 1 (boundary) or 2 (interior) live triangles.
/// - The number of common 1-ring neighbors of `u` and `v` must equal the number of
///   shared triangles (prevents non-manifold edges and pinched geometry).
/// - An interior edge connecting two boundary vertices is rejected (prevents boundary pinch).
fn passes_link_condition(
    u: u32,
    v: u32,
    tris: &[[u32; 3]],
    alive_tri: &[bool],
    vert_tris: &[Vec<usize>],
    is_boundary: &[bool],
) -> bool {
    let mut shared_tris = 0usize;
    let mut neighbors_u: Vec<u32> = Vec::new();
    for &ti in &vert_tris[u as usize] {
        if !alive_tri[ti] {
            continue;
        }
        let tri = tris[ti];
        if tri[0] == v || tri[1] == v || tri[2] == v {
            shared_tris += 1;
        }
        for &w in &tri {
            if w != u && w != v && !neighbors_u.contains(&w) {
                neighbors_u.push(w);
            }
        }
    }

    if shared_tris == 0 || shared_tris > 2 {
        return false;
    }

    // Disallow collapsing an interior edge whose endpoints are both on the boundary.
    if shared_tris == 2 && is_boundary[u as usize] && is_boundary[v as usize] {
        return false;
    }

    let mut common_neighbors = 0usize;
    let mut seen_v: Vec<u32> = Vec::new();
    for &ti in &vert_tris[v as usize] {
        if !alive_tri[ti] {
            continue;
        }
        for &w in &tris[ti] {
            if w != u && w != v && !seen_v.contains(&w) {
                seen_v.push(w);
                if neighbors_u.contains(&w) {
                    common_neighbors += 1;
                }
            }
        }
    }

    common_neighbors == shared_tris
}

/// Verify that moving `u` and `v` to `target` does not flip or degenerate any surviving triangle.
#[allow(clippy::too_many_arguments)]
fn passes_normal_guard(
    u: u32,
    v: u32,
    target: [f64; 3],
    positions: &[[f64; 3]],
    tris: &[[u32; 3]],
    alive_tri: &[bool],
    vert_tris: &[Vec<usize>],
    min_normal_dot: f64,
) -> bool {
    for &vertex in &[u, v] {
        for &ti in &vert_tris[vertex as usize] {
            if !alive_tri[ti] {
                continue;
            }
            let tri = tris[ti];
            // Skip triangles that will be removed by collapsing (u, v).
            let has_u = tri[0] == u || tri[1] == u || tri[2] == u;
            let has_v = tri[0] == v || tri[1] == v || tri[2] == v;
            if has_u && has_v {
                continue;
            }

            let p0 = positions[tri[0] as usize];
            let p1 = positions[tri[1] as usize];
            let p2 = positions[tri[2] as usize];

            let q0 = if tri[0] == u || tri[0] == v { target } else { p0 };
            let q1 = if tri[1] == u || tri[1] == v { target } else { p1 };
            let q2 = if tri[2] == u || tri[2] == v { target } else { p2 };

            let new_cross = cross_f64(sub_f64(q1, q0), sub_f64(q2, q0));
            let new_len_sq = dot_f64(new_cross, new_cross);
            if new_len_sq < 1e-18 {
                return false;
            }

            let old_cross = cross_f64(sub_f64(p1, p0), sub_f64(p2, p0));
            let old_len_sq = dot_f64(old_cross, old_cross);
            if old_len_sq >= 1e-18 {
                let cos_angle =
                    dot_f64(old_cross, new_cross) / (old_len_sq.sqrt() * new_len_sq.sqrt());
                if cos_angle < min_normal_dot {
                    return false;
                }
            }
        }
    }
    true
}

/// Default `LOD0..LOD3` triangle budget ratios (100%, 50%, 25%, 10%).
pub const DEFAULT_LOD_BUDGETS: [f32; 4] = [1.0, 0.50, 0.25, 0.10];

/// Default screen-space height/coverage switch thresholds for `LOD0..LOD3`.
///
/// A mesh covering `>= 0.50` of viewport height uses `LOD0`, `>= 0.25` uses `LOD1`,
/// `>= 0.10` uses `LOD2`, and `< 0.10` uses `LOD3`.
pub const DEFAULT_SCREEN_THRESHOLDS: [f32; 4] = [0.50, 0.25, 0.10, 0.0];

/// A single level of detail inside a [`LodChain`].
#[derive(Clone, Debug, PartialEq)]
pub struct LodLevel {
    /// Level index (`0` = highest detail, `3` = lowest detail).
    pub level: usize,
    /// Decimated mesh for this LOD level.
    pub mesh: LodMesh,
    /// Target triangle budget ratio relative to `LOD0` (e.g. `1.0`, `0.5`, `0.25`, `0.10`).
    pub triangle_budget_ratio: f32,
    /// Minimum normalized screen-space coverage in `[0.0, 1.0]` at which this LOD is active.
    pub screen_coverage_threshold: f32,
    /// Maximum quadric error reached when simplifying to this level.
    pub max_quadric_error: f64,
}

/// Automatic `LOD0..LOD3` mesh chain with screen-space switch thresholds.
#[derive(Clone, Debug, PartialEq)]
pub struct LodChain {
    pub levels: Vec<LodLevel>,
}

impl LodChain {
    /// Generate a standard 4-level `LOD0..LOD3` chain (100%, 50%, 25%, 10% triangle budgets)
    /// using default decimation settings.
    pub fn generate_default(base_mesh: &LodMesh) -> Self {
        Self::generate(base_mesh, &DecimateConfig::default())
    }

    /// Generate a 4-level `LOD0..LOD3` chain (100%, 50%, 25%, 10% triangle budgets)
    /// progressively decimating from `LOD0` with the supplied `base_config` parameters
    /// (boundary weight, normal guard, seam preservation, max error).
    pub fn generate(base_mesh: &LodMesh, base_config: &DecimateConfig) -> Self {
        let base_tris = base_mesh.triangle_count();
        let mut levels = Vec::with_capacity(4);

        // LOD0: 100% original mesh.
        levels.push(LodLevel {
            level: 0,
            mesh: base_mesh.clone(),
            triangle_budget_ratio: DEFAULT_LOD_BUDGETS[0],
            screen_coverage_threshold: DEFAULT_SCREEN_THRESHOLDS[0],
            max_quadric_error: 0.0,
        });

        let mut prev_mesh = base_mesh.clone();
        let mut running_error = 0.0f64;

        for lod_idx in 1..4 {
            let ratio = DEFAULT_LOD_BUDGETS[lod_idx];
            let target = ((base_tris as f32) * ratio).round().max(1.0) as usize;
            let cfg = DecimateConfig {
                target_triangles: target.min(prev_mesh.triangle_count()),
                ..*base_config
            };
            let res = decimate_qem(&prev_mesh, &cfg);
            running_error = running_error.max(res.max_error_reached);
            prev_mesh = res.mesh;
            levels.push(LodLevel {
                level: lod_idx,
                mesh: prev_mesh.clone(),
                triangle_budget_ratio: ratio,
                screen_coverage_threshold: DEFAULT_SCREEN_THRESHOLDS[lod_idx],
                max_quadric_error: running_error,
            });
        }

        Self { levels }
    }

    /// Return the LOD level by index (`0..=3`).
    pub fn level(&self, idx: usize) -> Option<&LodLevel> {
        self.levels.get(idx)
    }

    /// Select the appropriate [`LodLevel`] for a given normalized screen-space coverage in `[0.0, 1.0]`.
    pub fn select_for_screen_coverage(&self, screen_coverage: f32) -> &LodLevel {
        for level in &self.levels {
            if screen_coverage >= level.screen_coverage_threshold {
                return level;
            }
        }
        self.levels
            .last()
            .expect("LodChain always contains at least LOD0")
    }
}

#[inline]
fn canonical_edge(a: u32, b: u32) -> (u32, u32) {
    if a <= b { (a, b) } else { (b, a) }
}

#[inline]
fn sub_f64(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[inline]
fn dot_f64(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
fn cross_f64(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[inline]
fn len_f64(a: [f64; 3]) -> f64 {
    dot_f64(a, a).sqrt()
}

#[inline]
fn dist_sq_f64(a: [f64; 3], b: [f64; 3]) -> f64 {
    let d = sub_f64(a, b);
    dot_f64(d, d)
}

#[inline]
fn tri_unit_normal_f64(p0: [f64; 3], p1: [f64; 3], p2: [f64; 3]) -> Option<(f64, f64, f64)> {
    let c = cross_f64(sub_f64(p1, p0), sub_f64(p2, p0));
    let len = len_f64(c);
    if len > 1e-12 {
        Some((c[0] / len, c[1] / len, c[2] / len))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a subdivided flat/curved `nx x ny` grid mesh (2 * nx * ny triangles) with open boundaries.
    fn make_grid_mesh(nx: usize, ny: usize, bump_height: f32) -> LodMesh {
        let mut positions = Vec::with_capacity((nx + 1) * (ny + 1));
        let mut uvs = Vec::with_capacity((nx + 1) * (ny + 1));
        for j in 0..=ny {
            let v = j as f32 / ny as f32;
            for i in 0..=nx {
                let u = i as f32 / nx as f32;
                let x = u * 2.0 - 1.0;
                let y = v * 2.0 - 1.0;
                // Smooth dome in the interior that vanishes on the boundary.
                let z = bump_height * (1.0 - x * x).max(0.0) * (1.0 - y * y).max(0.0);
                positions.push(Vec3::new(x, y, z));
                uvs.push(Vec2::new(u, v));
            }
        }
        let mut triangles = Vec::with_capacity(nx * ny * 2);
        let stride = nx + 1;
        for j in 0..ny {
            for i in 0..nx {
                let v00 = (j * stride + i) as u32;
                let v10 = (j * stride + i + 1) as u32;
                let v01 = ((j + 1) * stride + i) as u32;
                let v11 = ((j + 1) * stride + i + 1) as u32;
                triangles.push([v00, v10, v11]);
                triangles.push([v00, v11, v01]);
            }
        }
        LodMesh::with_uvs(positions, triangles, uvs)
    }

    /// Build a closed UV sphere mesh (watertight) for closed-surface QEM tests.
    fn make_uv_sphere(rings: usize, sectors: usize, radius: f32) -> LodMesh {
        let mut positions = Vec::new();
        let mut triangles = Vec::new();
        positions.push(Vec3::new(0.0, radius, 0.0)); // north pole = 0
        for r in 1..rings {
            let phi = std::f32::consts::PI * (r as f32) / (rings as f32);
            let y = radius * phi.cos();
            let sin_phi = radius * phi.sin();
            for s in 0..sectors {
                let theta = std::f32::consts::TAU * (s as f32) / (sectors as f32);
                positions.push(Vec3::new(sin_phi * theta.cos(), y, sin_phi * theta.sin()));
            }
        }
        let south_pole = positions.len() as u32;
        positions.push(Vec3::new(0.0, -radius, 0.0));

        // Top cap
        for s in 0..sectors {
            let next = (s + 1) % sectors;
            triangles.push([0, 1 + next as u32, 1 + s as u32]);
        }
        // Middle bands
        for r in 0..(rings - 2) {
            let row0 = 1 + r * sectors;
            let row1 = 1 + (r + 1) * sectors;
            for s in 0..sectors {
                let next = (s + 1) % sectors;
                let a = (row0 + s) as u32;
                let b = (row0 + next) as u32;
                let c = (row1 + s) as u32;
                let d = (row1 + next) as u32;
                triangles.push([a, b, d]);
                triangles.push([a, d, c]);
            }
        }
        // Bottom cap
        let last_row = 1 + (rings - 2) * sectors;
        for s in 0..sectors {
            let next = (s + 1) % sectors;
            triangles.push([south_pole, (last_row + s) as u32, (last_row + next) as u32]);
        }

        LodMesh::new(positions, triangles)
    }

    #[test]
    fn qem_decimation_reaches_target_triangle_count_with_valid_indices() {
        let sphere = make_uv_sphere(12, 24, 1.0);
        let orig_tris = sphere.triangle_count();
        assert!(orig_tris >= 400);

        let target = orig_tris / 4;
        let cfg = DecimateConfig {
            target_triangles: target,
            ..Default::default()
        };
        let res = decimate_qem(&sphere, &cfg);

        assert!(res.collapses_performed > 0);
        assert!(res.mesh.has_valid_indices());
        assert!(
            res.mesh.triangle_count() <= target,
            "expected <= {target} triangles, got {}",
            res.mesh.triangle_count()
        );
        assert!(res.mesh.triangle_count() >= target.saturating_sub(4));
        // Surviving vertices should remain close to unit sphere radius.
        for p in &res.mesh.positions {
            let r = p.length();
            assert!(
                (r - 1.0).abs() < 0.15,
                "decimated sphere vertex drifted too far from radius 1.0: r={r}"
            );
        }
    }

    #[test]
    fn qem_boundary_penalty_preserves_open_grid_silhouette() {
        let grid = make_grid_mesh(10, 10, 0.25);
        assert_eq!(grid.triangle_count(), 200);

        let cfg = DecimateConfig {
            target_triangles: 80,
            boundary_weight: 500.0,
            ..Default::default()
        };
        let res = decimate_qem(&grid, &cfg);

        assert!(res.mesh.has_valid_indices());
        assert!(res.mesh.triangle_count() <= 80);

        // Verify the outer [-1, 1] x [-1, 1] silhouette bounding box is preserved.
        let mut min_x = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for p in &res.mesh.positions {
            min_x = min_x.min(p.x);
            max_x = max_x.max(p.x);
            min_y = min_y.min(p.y);
            max_y = max_y.max(p.y);
        }
        assert!((min_x - (-1.0)).abs() < 1e-4, "min_x drifted: {min_x}");
        assert!((max_x - 1.0).abs() < 1e-4, "max_x drifted: {max_x}");
        assert!((min_y - (-1.0)).abs() < 1e-4, "min_y drifted: {min_y}");
        assert!((max_y - 1.0).abs() < 1e-4, "max_y drifted: {max_y}");
    }

    #[test]
    fn lod_chain_is_monotonically_decreasing_with_screen_thresholds() {
        let sphere = make_uv_sphere(12, 24, 1.0);
        let chain = LodChain::generate_default(&sphere);

        assert_eq!(chain.levels.len(), 4);
        assert_eq!(chain.levels[0].triangle_budget_ratio, 1.0);
        assert_eq!(chain.levels[1].triangle_budget_ratio, 0.50);
        assert_eq!(chain.levels[2].triangle_budget_ratio, 0.25);
        assert_eq!(chain.levels[3].triangle_budget_ratio, 0.10);

        for i in 0..4 {
            assert_eq!(chain.levels[i].level, i);
            assert!(chain.levels[i].mesh.has_valid_indices());
            assert!(chain.levels[i].mesh.triangle_count() > 0);
        }

        // Strict monotonic decrease in triangle count and screen thresholds across LOD0..LOD3.
        for w in chain.levels.windows(2) {
            assert!(
                w[1].mesh.triangle_count() < w[0].mesh.triangle_count(),
                "LOD{} ({} tris) must have fewer triangles than LOD{} ({} tris)",
                w[1].level,
                w[1].mesh.triangle_count(),
                w[0].level,
                w[0].mesh.triangle_count()
            );
            assert!(
                w[1].screen_coverage_threshold < w[0].screen_coverage_threshold,
                "screen thresholds must decrease monotonically"
            );
        }

        // Screen-space selector picks expected LODs.
        assert_eq!(chain.select_for_screen_coverage(0.80).level, 0);
        assert_eq!(chain.select_for_screen_coverage(0.35).level, 1);
        assert_eq!(chain.select_for_screen_coverage(0.15).level, 2);
        assert_eq!(chain.select_for_screen_coverage(0.02).level, 3);
    }

    #[test]
    fn sex3d_uv_seams_split_vertices_instead_of_overwriting() {
        // Two triangles sharing edge 1-2, with different UVs on that edge's corners.
        let mut mesh = Mesh {
            positions: vec![
                Vec3::new(0.0, 0.0, 0.0),
                Vec3::new(1.0, 0.0, 0.0),
                Vec3::new(0.0, 1.0, 0.0),
                Vec3::new(1.0, 1.0, 0.0),
            ],
            ..Default::default()
        };
        let mut a = Face::new(vec![0, 1, 2]);
        a.uvs = vec![Vec2::new(0.0, 0.0), Vec2::new(0.5, 0.0), Vec2::new(0.0, 0.5)];
        let mut b = Face::new(vec![1, 3, 2]);
        b.uvs = vec![Vec2::new(0.6, 0.0), Vec2::new(1.0, 0.5), Vec2::new(0.6, 0.5)];
        mesh.faces = vec![a, b];
        mesh.seams.insert((1, 2));

        let lod = LodMesh::from_sex3d(&mesh);
        assert_eq!(lod.vertex_count(), 6, "positions 1 and 2 split at the UV seam");
        assert_eq!(lod.triangle_count(), 2);
        // Every triangle keeps its own corner UVs.
        let back = lod.to_sex3d();
        assert_eq!(back.faces[0].uvs, mesh.faces[0].uvs);
        assert_eq!(back.faces[1].uvs, mesh.faces[1].uvs);
        // The seam is carried to both copies of edge 1-2.
        assert_eq!(lod.seam_edges.len(), 2);
    }

    #[test]
    fn quadric_plane_and_sex3d_roundtrip() {
        // Plane z = 2.0 => 0*x + 0*y + 1*z - 2 = 0.
        let q = Quadric::from_plane(0.0, 0.0, 1.0, -2.0);
        assert!(q.evaluate([5.0, -3.0, 2.0]) < 1e-12);
        assert!((q.evaluate([0.0, 0.0, 5.0]) - 9.0).abs() < 1e-12);

        let grid = make_grid_mesh(3, 3, 0.1);
        let s3d = grid.to_sex3d();
        let back = LodMesh::from_sex3d(&s3d);
        assert_eq!(back.triangle_count(), grid.triangle_count());
        assert_eq!(back.vertex_count(), grid.vertex_count());
        assert_eq!(back.uvs.len(), grid.uvs.len());
    }
}
