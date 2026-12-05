// SPDX-License-Identifier: GPL-3.0-only
//! Catmull-Clark Subdivision Surfaces with semi-sharp creases.
//!
//! Pure-Rust implementation of Catmull-Clark (1978) subdivision with
//! DeRose–Kass–Truong (1998) semi-sharp crease rules for Polyamour:
//! - Supports arbitrary polygon meshes (triangles, quads, n-gons) and produces
//!   an all-quad mesh after each subdivision level.
//! - Per-edge crease sharpness `s >= 0.0` with linear decay `max(0.0, s - 1.0)`
//!   on child edges each level (`f32::INFINITY` stays infinitely sharp).
//! - Exact face-point, edge-point (smooth, sharp, fractional lerp, boundary),
//!   and vertex-point (smooth, dart, crease/boundary, corner) rules.
//! - Triangulation, smooth/flat normal recomputation, Euler characteristic,
//!   and `sex_3d::mesh::Mesh` conversion helpers.

use std::collections::{HashMap, HashSet};

use sex_3d::math::{Aabb, Vec3};
use sex_3d::mesh::{Face, Mesh};

/// Canonical undirected edge key `(min(a, b), max(a, b))`.
#[inline]
pub fn canonical_edge(a: u32, b: u32) -> (u32, u32) {
    if a < b { (a, b) } else { (b, a) }
}

/// Polygon mesh with optional per-edge crease sharpness for Catmull-Clark subdivision.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SubdivMesh {
    /// Vertex positions.
    pub vertices: Vec<Vec3>,
    /// Polygon faces (CCW vertex index loops; tris, quads, or n-gons).
    pub faces: Vec<Vec<u32>>,
    /// Per-edge crease sharpness (`>= 0.0`), keyed by canonical `(min_v, max_v)`.
    pub creases: HashMap<(u32, u32), f32>,
}

impl SubdivMesh {
    /// Create a new `SubdivMesh` with no creases.
    pub fn new(vertices: Vec<Vec3>, faces: Vec<Vec<u32>>) -> Self {
        Self {
            vertices,
            faces,
            creases: HashMap::new(),
        }
    }

    /// Create a new `SubdivMesh` with explicit per-edge creases.
    pub fn with_creases(
        vertices: Vec<Vec3>,
        faces: Vec<Vec<u32>>,
        creases: impl IntoIterator<Item = ((u32, u32), f32)>,
    ) -> Self {
        let mut mesh = Self::new(vertices, faces);
        for ((a, b), s) in creases {
            mesh.set_crease(a, b, s);
        }
        mesh
    }

    /// Set crease sharpness on undirected edge `(a, b)`. Values `<= 0.0` remove the crease.
    pub fn set_crease(&mut self, a: u32, b: u32, sharpness: f32) {
        if a == b {
            return;
        }
        let key = canonical_edge(a, b);
        if sharpness > 0.0 {
            self.creases.insert(key, sharpness);
        } else {
            self.creases.remove(&key);
        }
    }

    /// Get crease sharpness on undirected edge `(a, b)` (`0.0` if smooth).
    pub fn crease(&self, a: u32, b: u32) -> f32 {
        self.creases.get(&canonical_edge(a, b)).copied().unwrap_or(0.0)
    }

    /// Apply uniform crease sharpness to every edge currently present in `self.faces`.
    pub fn set_all_creases(&mut self, sharpness: f32) {
        if sharpness <= 0.0 {
            self.creases.clear();
            return;
        }
        let mut edges = Vec::new();
        for face in &self.faces {
            let k = face.len();
            if k < 2 {
                continue;
            }
            for i in 0..k {
                let a = face[i];
                let b = face[(i + 1) % k];
                if a != b {
                    edges.push(canonical_edge(a, b));
                }
            }
        }
        for e in edges {
            self.creases.insert(e, sharpness);
        }
    }

    /// Convert a `sex_3d::mesh::Mesh` into a `SubdivMesh`.
    pub fn from_sex3d(mesh: &Mesh) -> Self {
        let faces = mesh
            .faces
            .iter()
            .filter(|f| f.verts.len() >= 3)
            .map(|f| f.verts.clone())
            .collect();
        Self::new(mesh.positions.clone(), faces)
    }

    /// Convert this `SubdivMesh` into a `sex_3d::mesh::Mesh`.
    pub fn to_sex3d(&self) -> Mesh {
        let faces = self
            .faces
            .iter()
            .filter(|f| f.len() >= 3)
            .map(|verts| Face::new(verts.clone()))
            .collect();
        Mesh {
            positions: self.vertices.clone(),
            faces,
            ..Mesh::default()
        }
    }

    /// Construct a centered cube with half-extent `h` (6 quads, 8 vertices, outward CCW winding).
    pub fn cube(half_extent: f32) -> Self {
        let h = half_extent;
        let vertices = vec![
            Vec3::new(-h, -h, -h), // 0
            Vec3::new(h, -h, -h),  // 1
            Vec3::new(h, h, -h),   // 2
            Vec3::new(-h, h, -h),  // 3
            Vec3::new(-h, -h, h),  // 4
            Vec3::new(h, -h, h),   // 5
            Vec3::new(h, h, h),    // 6
            Vec3::new(-h, h, h),   // 7
        ];
        let faces = vec![
            vec![0, 3, 2, 1], // -Z
            vec![4, 5, 6, 7], // +Z
            vec![0, 1, 5, 4], // -Y
            vec![2, 3, 7, 6], // +Y
            vec![0, 4, 7, 3], // -X
            vec![1, 2, 6, 5], // +X
        ];
        Self::new(vertices, faces)
    }

    /// Construct an open `nx × ny` quad grid on the `z = 0` plane spanning `[0, width] × [0, height]`.
    pub fn open_grid(nx: usize, ny: usize, width: f32, height: f32) -> Self {
        let nx = nx.max(1);
        let ny = ny.max(1);
        let mut vertices = Vec::with_capacity((nx + 1) * (ny + 1));
        for j in 0..=ny {
            let y = height * (j as f32) / (ny as f32);
            for i in 0..=nx {
                let x = width * (i as f32) / (nx as f32);
                vertices.push(Vec3::new(x, y, 0.0));
            }
        }
        let stride = nx + 1;
        let mut faces = Vec::with_capacity(nx * ny);
        for j in 0..ny {
            for i in 0..nx {
                let v00 = (j * stride + i) as u32;
                let v10 = (j * stride + i + 1) as u32;
                let v11 = ((j + 1) * stride + i + 1) as u32;
                let v01 = ((j + 1) * stride + i) as u32;
                faces.push(vec![v00, v10, v11, v01]);
            }
        }
        Self::new(vertices, faces)
    }

    /// Perform `levels` iterations of Catmull-Clark subdivision.
    ///
    /// When `levels == 0`, returns a clone of `self`. For `levels >= 1`,
    /// every resulting face is a quad.
    pub fn subdivide(&self, levels: u32) -> Self {
        let mut current = self.clone();
        for _ in 0..levels {
            current = current.subdivide_once();
        }
        current
    }

    /// Perform a single Catmull-Clark subdivision step.
    pub fn subdivide_once(&self) -> Self {
        let num_orig_verts = self.vertices.len();
        let num_faces = self.faces.len();

        if num_orig_verts == 0 || num_faces == 0 {
            return self.clone();
        }

        // 1. Compute face points (centroid of each face's vertices).
        let mut face_points = Vec::with_capacity(num_faces);
        for face in &self.faces {
            if face.is_empty() {
                face_points.push(Vec3::ZERO);
                continue;
            }
            let mut sum = Vec3::ZERO;
            for &vi in face {
                sum += self.vertices[vi as usize];
            }
            face_points.push(sum / (face.len() as f32));
        }

        // 2. Build edge -> incident faces adjacency and vertex -> incident faces/edges adjacency.
        let mut edge_faces: HashMap<(u32, u32), Vec<usize>> = HashMap::new();
        let mut edge_order: Vec<(u32, u32)> = Vec::new();
        let mut vert_faces: Vec<Vec<usize>> = vec![Vec::new(); num_orig_verts];
        let mut vert_edges: Vec<Vec<(u32, u32)>> = vec![Vec::new(); num_orig_verts];

        for (fi, face) in self.faces.iter().enumerate() {
            let k = face.len();
            if k < 3 {
                continue;
            }
            for i in 0..k {
                let a = face[i];
                let b = face[(i + 1) % k];
                vert_faces[a as usize].push(fi);
                if a == b {
                    continue;
                }
                let key = canonical_edge(a, b);
                let entry = edge_faces.entry(key).or_insert_with(|| {
                    edge_order.push(key);
                    Vec::with_capacity(2)
                });
                entry.push(fi);
            }
        }

        for &edge in &edge_order {
            vert_edges[edge.0 as usize].push(edge);
            vert_edges[edge.1 as usize].push(edge);
        }

        // 3. Compute edge points according to smooth, sharp, fractional crease, and boundary rules.
        let mut edge_points = Vec::with_capacity(edge_order.len());
        let mut edge_to_point_idx: HashMap<(u32, u32), u32> =
            HashMap::with_capacity(edge_order.len());
        let first_face_idx = num_orig_verts as u32;
        let first_edge_idx = (num_orig_verts + num_faces) as u32;

        for (ei, &edge) in edge_order.iter().enumerate() {
            let p0 = self.vertices[edge.0 as usize];
            let p1 = self.vertices[edge.1 as usize];
            let sharp_pt = (p0 + p1) * 0.5;
            let inc_faces = &edge_faces[&edge];
            let sharpness = self.crease(edge.0, edge.1);

            let edge_pt = if inc_faces.len() != 2 {
                // Boundary edge (1 incident face) or non-manifold edge -> midpoint rule.
                sharp_pt
            } else if sharpness >= 1.0 {
                // Sharp crease edge.
                sharp_pt
            } else {
                let f0 = face_points[inc_faces[0]];
                let f1 = face_points[inc_faces[1]];
                let smooth_pt = (p0 + p1 + f0 + f1) * 0.25;
                if sharpness > 0.0 {
                    // Semi-sharp fractional crease lerp between smooth and sharp.
                    smooth_pt.lerp(sharp_pt, sharpness)
                } else {
                    smooth_pt
                }
            };

            edge_points.push(edge_pt);
            edge_to_point_idx.insert(edge, first_edge_idx + ei as u32);
        }

        // 4. Compute updated original vertex positions.
        let mut new_vertices = Vec::with_capacity(num_orig_verts + num_faces + edge_order.len());

        for vi in 0..num_orig_verts {
            let p = self.vertices[vi];
            let inc_edges = &vert_edges[vi];
            let inc_faces = &vert_faces[vi];

            if inc_edges.is_empty() {
                new_vertices.push(p);
                continue;
            }

            // Collect incident sharp/boundary edges: (other_vertex, effective_sharpness, is_boundary).
            let mut sharp_neighbors: Vec<(u32, f32, bool)> = Vec::new();
            for &edge in inc_edges {
                let is_boundary = edge_faces[&edge].len() == 1;
                let s = self.crease(edge.0, edge.1);
                if is_boundary || s > 0.0 {
                    let other = if edge.0 as usize == vi { edge.1 } else { edge.0 };
                    let eff_s = if is_boundary { f32::INFINITY } else { s };
                    sharp_neighbors.push((other, eff_s, is_boundary));
                }
            }

            // Compute smooth Catmull-Clark vertex point: (F + 2R + (n - 3)P) / n
            let compute_smooth = || {
                let n_f = inc_faces.len() as f32;
                let n_e = inc_edges.len() as f32;
                if n_f == 0.0 || n_e == 0.0 {
                    return p;
                }
                let mut f_sum = Vec3::ZERO;
                for &fi in inc_faces {
                    f_sum += face_points[fi];
                }
                let f_avg = f_sum / n_f;

                let mut r_sum = Vec3::ZERO;
                for &edge in inc_edges {
                    let mid = (self.vertices[edge.0 as usize] + self.vertices[edge.1 as usize]) * 0.5;
                    r_sum += mid;
                }
                let r_avg = r_sum / n_e;

                (f_avg + r_avg * 2.0 + p * (n_e - 3.0)) / n_e
            };

            let updated = match sharp_neighbors.len() {
                0 | 1 => {
                    // Smooth interior vertex (0) or dart vertex (1) -> smooth rule.
                    compute_smooth()
                }
                2 => {
                    // Crease or boundary vertex: (v_prev + 6P + v_next) / 8
                    let v_prev = self.vertices[sharp_neighbors[0].0 as usize];
                    let v_next = self.vertices[sharp_neighbors[1].0 as usize];
                    let crease_pt = (v_prev + p * 6.0 + v_next) * 0.125;

                    let any_boundary = sharp_neighbors[0].2 || sharp_neighbors[1].2;
                    let s0 = sharp_neighbors[0].1;
                    let s1 = sharp_neighbors[1].1;

                    if any_boundary || (s0 >= 1.0 && s1 >= 1.0) {
                        crease_pt
                    } else {
                        let s_avg = (s0.min(1.0) + s1.min(1.0)) * 0.5;
                        compute_smooth().lerp(crease_pt, s_avg.clamp(0.0, 1.0))
                    }
                }
                _ => {
                    // Corner vertex (>= 3 incident sharp/boundary edges) -> fixed at P.
                    let has_full_sharp = sharp_neighbors
                        .iter()
                        .filter(|&&(_, s, is_b)| is_b || s >= 1.0)
                        .count()
                        >= 3;
                    if has_full_sharp {
                        p
                    } else {
                        let sum_s: f32 = sharp_neighbors
                            .iter()
                            .map(|&(_, s, is_b)| if is_b { 1.0 } else { s.min(1.0) })
                            .sum();
                        let avg_s = (sum_s / (sharp_neighbors.len() as f32)).clamp(0.0, 1.0);
                        if avg_s >= 1.0 {
                            p
                        } else {
                            compute_smooth().lerp(p, avg_s)
                        }
                    }
                }
            };

            new_vertices.push(updated);
        }

        // Append face points and edge points.
        new_vertices.extend_from_slice(&face_points);
        new_vertices.extend_from_slice(&edge_points);

        // 5. Build new quad faces.
        let mut new_faces = Vec::with_capacity(self.faces.iter().map(|f| f.len()).sum());
        for (fi, face) in self.faces.iter().enumerate() {
            let k = face.len();
            if k < 3 {
                continue;
            }
            let f_idx = first_face_idx + fi as u32;
            for i in 0..k {
                let v_curr = face[i];
                let v_next = face[(i + 1) % k];
                let v_prev = face[(i + k - 1) % k];
                let e_next = edge_to_point_idx[&canonical_edge(v_curr, v_next)];
                let e_prev = edge_to_point_idx[&canonical_edge(v_prev, v_curr)];
                new_faces.push(vec![v_curr, e_next, f_idx, e_prev]);
            }
        }

        // 6. Propagate and decay crease sharpness on child edges: max(0.0, s - 1.0).
        let mut new_creases = HashMap::new();
        for &edge in &edge_order {
            let s = self.crease(edge.0, edge.1);
            if s > 1.0 {
                let child_s = (s - 1.0).max(0.0);
                if child_s > 0.0 {
                    let e_idx = edge_to_point_idx[&edge];
                    new_creases.insert(canonical_edge(edge.0, e_idx), child_s);
                    new_creases.insert(canonical_edge(edge.1, e_idx), child_s);
                }
            }
        }

        SubdivMesh {
            vertices: new_vertices,
            faces: new_faces,
            creases: new_creases,
        }
    }

    /// Fan-triangulate all polygon faces into triangle vertex-index triples.
    pub fn triangulate(&self) -> Vec<[u32; 3]> {
        let mut tris = Vec::new();
        for face in &self.faces {
            if face.len() < 3 {
                continue;
            }
            let v0 = face[0];
            for i in 1..(face.len() - 1) {
                tris.push([v0, face[i], face[i + 1]]);
            }
        }
        tris
    }

    /// Compute one unit flat normal per face using Newell's method (robust for quads & n-gons).
    pub fn compute_flat_normals(&self) -> Vec<Vec3> {
        let mut normals = Vec::with_capacity(self.faces.len());
        for face in &self.faces {
            let k = face.len();
            if k < 3 {
                normals.push(Vec3::ZERO);
                continue;
            }
            let mut n = Vec3::ZERO;
            for i in 0..k {
                let a = self.vertices[face[i] as usize];
                let b = self.vertices[face[(i + 1) % k] as usize];
                n.x += (a.y - b.y) * (a.z + b.z);
                n.y += (a.z - b.z) * (a.x + b.x);
                n.z += (a.x - b.x) * (a.y + b.y);
            }
            normals.push(n.normalize());
        }
        normals
    }

    /// Compute area-weighted smooth unit normals per vertex.
    pub fn compute_smooth_normals(&self) -> Vec<Vec3> {
        let mut acc = vec![Vec3::ZERO; self.vertices.len()];
        for face in &self.faces {
            let k = face.len();
            if k < 3 {
                continue;
            }
            let v0 = self.vertices[face[0] as usize];
            for i in 1..(k - 1) {
                let i1 = face[i] as usize;
                let i2 = face[i + 1] as usize;
                let cross = (self.vertices[i1] - v0).cross(self.vertices[i2] - v0);
                acc[face[0] as usize] += cross;
                acc[i1] += cross;
                acc[i2] += cross;
            }
        }
        acc.into_iter().map(|n| n.normalize()).collect()
    }

    /// Count unique undirected edges across all faces.
    pub fn edge_count(&self) -> usize {
        let mut edges = HashSet::new();
        for face in &self.faces {
            let k = face.len();
            if k < 2 {
                continue;
            }
            for i in 0..k {
                let a = face[i];
                let b = face[(i + 1) % k];
                if a != b {
                    edges.insert(canonical_edge(a, b));
                }
            }
        }
        edges.len()
    }

    /// Count boundary edges (edges incident to exactly one face).
    pub fn boundary_edge_count(&self) -> usize {
        let mut counts: HashMap<(u32, u32), usize> = HashMap::new();
        for face in &self.faces {
            let k = face.len();
            if k < 2 {
                continue;
            }
            for i in 0..k {
                let a = face[i];
                let b = face[(i + 1) % k];
                if a != b {
                    *counts.entry(canonical_edge(a, b)).or_insert(0) += 1;
                }
            }
        }
        counts.values().filter(|&&c| c == 1).count()
    }

    /// Compute the topological Euler characteristic `χ = V - E + F`
    /// over referenced vertices, unique edges, and faces.
    pub fn euler_characteristic(&self) -> i64 {
        let mut used_verts = HashSet::new();
        let mut edges = HashSet::new();
        for face in &self.faces {
            let k = face.len();
            if k < 3 {
                continue;
            }
            for i in 0..k {
                let a = face[i];
                let b = face[(i + 1) % k];
                used_verts.insert(a);
                if a != b {
                    edges.insert(canonical_edge(a, b));
                }
            }
        }
        let v = used_verts.len() as i64;
        let e = edges.len() as i64;
        let f = self.faces.iter().filter(|f| f.len() >= 3).count() as i64;
        v - e + f
    }

    /// Axis-aligned bounding box of all vertices.
    pub fn aabb(&self) -> Aabb {
        let mut aabb = Aabb::EMPTY;
        for &v in &self.vertices {
            aabb.grow(v);
        }
        aabb
    }

    /// Signed volume of the triangulated mesh (positive for closed outward-CCW solids).
    pub fn signed_volume(&self) -> f64 {
        let mut vol6 = 0.0_f64;
        for [i0, i1, i2] in self.triangulate() {
            let a = self.vertices[i0 as usize];
            let b = self.vertices[i1 as usize];
            let c = self.vertices[i2 as usize];
            let ax = a.x as f64;
            let ay = a.y as f64;
            let az = a.z as f64;
            let bx = b.x as f64;
            let by = b.y as f64;
            let bz = b.z as f64;
            let cx = c.x as f64;
            let cy = c.y as f64;
            let cz = c.z as f64;
            vol6 += ax * (by * cz - bz * cy)
                + ay * (bz * cx - bx * cz)
                + az * (bx * cy - by * cx);
        }
        vol6 / 6.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cube_catmull_clark_topology_and_euler() {
        let cube = SubdivMesh::cube(1.0);
        assert_eq!(cube.vertices.len(), 8);
        assert_eq!(cube.faces.len(), 6);
        assert_eq!(cube.edge_count(), 12);
        assert_eq!(cube.euler_characteristic(), 2);

        let l1 = cube.subdivide(1);
        assert_eq!(l1.faces.len(), 24);
        assert_eq!(l1.vertices.len(), 26); // 8 orig + 6 face + 12 edge
        assert_eq!(l1.edge_count(), 48);
        assert_eq!(l1.euler_characteristic(), 2);
        assert!(l1.faces.iter().all(|f| f.len() == 4));
        assert_eq!(l1.triangulate().len(), 48);

        let l2 = cube.subdivide(2);
        assert_eq!(l2.faces.len(), 96);
        assert_eq!(l2.vertices.len(), 98); // 26 + 24 + 48
        assert_eq!(l2.edge_count(), 192);
        assert_eq!(l2.euler_characteristic(), 2);
        assert!(l2.faces.iter().all(|f| f.len() == 4));
        assert_eq!(l2.triangulate().len(), 192);
    }

    #[test]
    fn cube_smooth_subdivision_converges_toward_sphere() {
        let cube = SubdivMesh::cube(1.0);
        let l3 = cube.subdivide(3);
        assert_eq!(l3.faces.len(), 384);
        assert_eq!(l3.euler_characteristic(), 2);

        // Compute radial distances from origin: should tighten closely around a sphere radius.
        let mut r_min = f32::INFINITY;
        let mut r_max = 0.0_f32;
        for &v in &l3.vertices {
            let r = v.length();
            r_min = r_min.min(r);
            r_max = r_max.max(r);
        }
        // Original cube has r_min = 1.0 (face centers) and r_max = sqrt(3) ≈ 1.732 (ratio 1.732).
        // After 3 levels of Catmull-Clark, radii converge tightly (ratio < 1.06).
        assert!(
            r_max / r_min < 1.06,
            "expected sphere-like convergence, got r_min={r_min}, r_max={r_max}"
        );

        // Smooth normals on the subdivided cube should align closely with radial directions.
        let smooth_normals = l3.compute_smooth_normals();
        assert_eq!(smooth_normals.len(), l3.vertices.len());
        for (&v, &n) in l3.vertices.iter().zip(smooth_normals.iter()) {
            let radial = v.normalize();
            assert!(
                n.dot(radial) > 0.99,
                "expected outward radial normal, dot={}",
                n.dot(radial)
            );
        }

        // Flat normals should all be unit length and outward facing.
        let flat_normals = l3.compute_flat_normals();
        assert_eq!(flat_normals.len(), l3.faces.len());
        for (face, &n) in l3.faces.iter().zip(flat_normals.iter()) {
            assert!((n.length() - 1.0).abs() < 1e-4);
            let centroid = face
                .iter()
                .fold(Vec3::ZERO, |acc, &vi| acc + l3.vertices[vi as usize])
                / (face.len() as f32);
            assert!(n.dot(centroid) > 0.0);
        }
    }

    #[test]
    fn infinitely_sharp_cube_stays_sharp_cube() {
        let mut cube = SubdivMesh::cube(1.0);
        cube.set_all_creases(f32::INFINITY);

        let l2 = cube.subdivide(2);
        assert_eq!(l2.faces.len(), 96);
        assert_eq!(l2.euler_characteristic(), 2);

        // AABB must remain exact [-1, 1]^3.
        let aabb = l2.aabb();
        assert!(aabb.min.approx_eq(Vec3::splat(-1.0), 1e-5));
        assert!(aabb.max.approx_eq(Vec3::splat(1.0), 1e-5));

        // Volume must remain exact 8.0.
        let vol = l2.signed_volume();
        assert!((vol - 8.0).abs() < 1e-4, "expected volume 8.0, got {vol}");

        // Every vertex must lie on the boundary of the cube (max(|x|, |y|, |z|) == 1).
        for &v in &l2.vertices {
            let m = v.abs().max_elem();
            assert!(
                (m - 1.0).abs() < 1e-5,
                "vertex {v:?} drifted off cube surface (max_elem={m})"
            );
        }
    }

    #[test]
    fn crease_sharpness_decays_and_fractional_creases_blend() {
        let mut cube_sharp = SubdivMesh::cube(1.0);
        cube_sharp.set_all_creases(2.0);
        let l1 = cube_sharp.subdivide(1);
        // After 1 level, sharpness 2.0 decays to 1.0 on child edges.
        assert!(!l1.creases.is_empty());
        for &s in l1.creases.values() {
            assert!((s - 1.0).abs() < 1e-6);
        }
        let l2 = l1.subdivide(1);
        // After 2nd level, sharpness 1.0 decays to 0.0 (all creases removed).
        assert!(l2.creases.is_empty());

        // Fractional crease (0.5) should produce edge point midway between smooth and sharp.
        let mut cube_frac = SubdivMesh::cube(1.0);
        cube_frac.set_all_creases(0.5);
        let cube_smooth = SubdivMesh::cube(1.0);
        let mut cube_hard = SubdivMesh::cube(1.0);
        cube_hard.set_all_creases(1.0);

        let vol_smooth = cube_smooth.subdivide(1).signed_volume();
        let vol_frac = cube_frac.subdivide(1).signed_volume();
        let vol_hard = cube_hard.subdivide(1).signed_volume();
        assert!(
            vol_smooth < vol_frac && vol_frac < vol_hard,
            "expected smooth({vol_smooth}) < frac({vol_frac}) < hard({vol_hard})"
        );
    }

    #[test]
    fn open_grid_preserves_boundary_and_planarity() {
        let grid = SubdivMesh::open_grid(2, 2, 2.0, 2.0);
        assert_eq!(grid.faces.len(), 4);
        assert_eq!(grid.boundary_edge_count(), 8);
        assert_eq!(grid.euler_characteristic(), 1); // disk topology: V=9, E=12, F=4 -> 1

        let l1 = grid.subdivide(1);
        assert_eq!(l1.faces.len(), 16);
        assert_eq!(l1.boundary_edge_count(), 16);
        assert_eq!(l1.euler_characteristic(), 1);
        assert!(l1.faces.iter().all(|f| f.len() == 4));

        // All vertices remain planar on z = 0 and within [0, 2] x [0, 2].
        for &v in &l1.vertices {
            assert!(v.z.abs() < 1e-6, "vertex drifted off z=0: {v:?}");
            assert!(v.x >= -1e-6 && v.x <= 2.0 + 1e-6);
            assert!(v.y >= -1e-6 && v.y <= 2.0 + 1e-6);
        }

        // Interior center vertex (1, 1, 0) stays at (1, 1, 0), and edge midpoints on straight
        // sides (e.g. (1, 0, 0)) stay on the exact boundary y = 0.
        assert!(l1.vertices.iter().any(|v| v.approx_eq(Vec3::new(1.0, 1.0, 0.0), 1e-5)));
        assert!(l1.vertices.iter().any(|v| v.approx_eq(Vec3::new(1.0, 0.0, 0.0), 1e-5)));
        assert!(l1.vertices.iter().any(|v| v.approx_eq(Vec3::new(0.0, 1.0, 0.0), 1e-5)));
    }

    #[test]
    fn triangle_and_ngon_subdivide_to_all_quads() {
        // Tetrahedron (4 triangles, Euler = 2).
        let tet = SubdivMesh::new(
            vec![
                Vec3::new(1.0, 1.0, 1.0),
                Vec3::new(-1.0, -1.0, 1.0),
                Vec3::new(-1.0, 1.0, -1.0),
                Vec3::new(1.0, -1.0, -1.0),
            ],
            vec![
                vec![0, 1, 2],
                vec![0, 3, 1],
                vec![0, 2, 3],
                vec![1, 3, 2],
            ],
        );
        assert_eq!(tet.euler_characteristic(), 2);
        let l1 = tet.subdivide(1);
        assert_eq!(l1.faces.len(), 12); // 4 tris * 3 quads each
        assert!(l1.faces.iter().all(|f| f.len() == 4));
        assert_eq!(l1.euler_characteristic(), 2);

        // Single pentagon (5-gon) -> 5 quads.
        let pent = SubdivMesh::new(
            (0..5)
                .map(|i| {
                    let a = (i as f32) * core::f32::consts::TAU / 5.0;
                    Vec3::new(a.cos(), a.sin(), 0.0)
                })
                .collect(),
            vec![vec![0, 1, 2, 3, 4]],
        );
        let pl1 = pent.subdivide(1);
        assert_eq!(pl1.faces.len(), 5);
        assert!(pl1.faces.iter().all(|f| f.len() == 4));
        assert_eq!(pl1.euler_characteristic(), 1);
    }
}
