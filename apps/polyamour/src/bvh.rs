// SPDX-License-Identifier: GPL-3.0-only
//! Surface-Area-Heuristic (SAH) Bounding Volume Hierarchy (`Bvh`) for Polyamour.
//!
//! Replaces O(N) brute-force scans on dense 3D scenes with:
//! - Binned SAH BVH construction over triangle / mesh AABBs.
//! - Zero-allocation iterative O(log N) ray-AABB + Möller–Trumbore ray-triangle
//!   picking (`Bvh::raycast`) with front-to-back child ordering.
//! - 6-plane view-frustum culling (`Bvh::frustum_cull`, `Bvh::frustum_cull_objects`)
//!   with early subtree rejection and early subtree acceptance.

use sex_3d::math::{Aabb, Mat4, Vec3};
use sex_3d::mesh::Mesh;

const SAH_BINS: usize = 12;
const MAX_LEAF_PRIMS: usize = 4;
const TRAVERSAL_COST: f32 = 1.0;
const INTERSECT_COST: f32 = 1.5;
const RAY_EPSILON: f32 = 1e-7;

/// Indexed triangle primitive stored in a [`Bvh`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BvhTriangle {
    pub v0: Vec3,
    pub v1: Vec3,
    pub v2: Vec3,
    pub object_id: u32,
    pub prim_id: u32,
}

impl BvhTriangle {
    pub const fn new(v0: Vec3, v1: Vec3, v2: Vec3, object_id: u32, prim_id: u32) -> Self {
        Self {
            v0,
            v1,
            v2,
            object_id,
            prim_id,
        }
    }

    /// Tight axis-aligned bounding box enclosing all three vertices.
    #[inline]
    pub fn aabb(&self) -> Aabb {
        let mut b = Aabb::EMPTY;
        b.grow(self.v0);
        b.grow(self.v1);
        b.grow(self.v2);
        b
    }

    /// Geometric centroid of the triangle.
    #[inline]
    pub fn centroid(&self) -> Vec3 {
        (self.v0 + self.v1 + self.v2) * (1.0 / 3.0)
    }
}

/// Extract world-space triangles from a `sex_3d::Mesh` (fan-triangulating n-gons).
pub fn triangles_from_mesh(mesh: &Mesh, transform: &Mat4, object_id: u32) -> Vec<BvhTriangle> {
    let mut tris = Vec::new();
    let mut prim_id = 0u32;
    for face in &mesh.faces {
        if face.verts.len() < 3 {
            continue;
        }
        let v0 = transform.transform_point(mesh.positions[face.verts[0] as usize]);
        for i in 1..(face.verts.len() - 1) {
            let v1 = transform.transform_point(mesh.positions[face.verts[i] as usize]);
            let v2 = transform.transform_point(mesh.positions[face.verts[i + 1] as usize]);
            tris.push(BvhTriangle::new(v0, v1, v2, object_id, prim_id));
            prim_id = prim_id.saturating_add(1);
        }
    }
    tris
}

/// 3D ray for viewport picking and intersection queries.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ray {
    pub origin: Vec3,
    pub dir: Vec3,
}

impl Ray {
    pub const fn new(origin: Vec3, dir: Vec3) -> Self {
        Self { origin, dir }
    }

    #[inline]
    pub fn point_at(&self, t: f32) -> Vec3 {
        self.origin + self.dir * t
    }
}

/// Closest ray-triangle intersection result.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RayHit {
    pub t: f32,
    /// Barycentric coordinate `u` (weight on `v1`).
    pub u: f32,
    /// Barycentric coordinate `v` (weight on `v2`).
    pub v: f32,
    pub position: Vec3,
    pub normal: Vec3,
    pub object_id: u32,
    pub prim_id: u32,
    pub tri_index: usize,
}

/// Half-space plane `normal.dot(p) + d >= 0` (points with non-negative signed distance are inside).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Plane {
    pub normal: Vec3,
    pub d: f32,
}

impl Plane {
    /// Construct a normalized plane from `(a, b, c, d)` where `ax + by + cz + d >= 0`.
    pub fn from_abcd(a: f32, b: f32, c: f32, d: f32) -> Self {
        let n = Vec3::new(a, b, c);
        let len = n.length();
        if len > 1e-20 {
            Self {
                normal: n / len,
                d: d / len,
            }
        } else {
            Self {
                normal: Vec3::ZERO,
                d,
            }
        }
    }

    /// Construct a normalized plane passing through `point` with inward-pointing `normal`.
    pub fn from_point_normal(point: Vec3, normal: Vec3) -> Self {
        let n = normal.normalize();
        Self {
            normal: n,
            d: -n.dot(point),
        }
    }

    #[inline]
    pub fn signed_distance(&self, p: Vec3) -> f32 {
        self.normal.dot(p) + self.d
    }
}

/// Classification of an AABB against a 6-plane view frustum.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrustumTest {
    /// Entirely outside at least one plane.
    Outside,
    /// Straddles one or more planes (potentially visible).
    Intersect,
    /// Entirely inside all 6 planes.
    Inside,
}

/// 6-plane view frustum (left, right, bottom, top, near, far) with inward-pointing normals.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frustum {
    pub planes: [Plane; 6],
}

impl Frustum {
    pub const fn from_planes(planes: [Plane; 6]) -> Self {
        Self { planes }
    }

    /// Extract 6 normalized frustum planes from a column-major view-projection matrix
    /// (Gribb–Hartmann method for `[-w, w]` clip space).
    pub fn from_view_proj(vp: &Mat4) -> Self {
        let row = |r: usize| -> [f32; 4] {
            [vp.cols[0][r], vp.cols[1][r], vp.cols[2][r], vp.cols[3][r]]
        };
        let r0 = row(0);
        let r1 = row(1);
        let r2 = row(2);
        let r3 = row(3);

        Self {
            planes: [
                // Left:   row3 + row0 >= 0
                Plane::from_abcd(r3[0] + r0[0], r3[1] + r0[1], r3[2] + r0[2], r3[3] + r0[3]),
                // Right:  row3 - row0 >= 0
                Plane::from_abcd(r3[0] - r0[0], r3[1] - r0[1], r3[2] - r0[2], r3[3] - r0[3]),
                // Bottom: row3 + row1 >= 0
                Plane::from_abcd(r3[0] + r1[0], r3[1] + r1[1], r3[2] + r1[2], r3[3] + r1[3]),
                // Top:    row3 - row1 >= 0
                Plane::from_abcd(r3[0] - r1[0], r3[1] - r1[1], r3[2] - r1[2], r3[3] - r1[3]),
                // Near:   row3 + row2 >= 0
                Plane::from_abcd(r3[0] + r2[0], r3[1] + r2[1], r3[2] + r2[2], r3[3] + r2[3]),
                // Far:    row3 - row2 >= 0
                Plane::from_abcd(r3[0] - r2[0], r3[1] - r2[1], r3[2] - r2[2], r3[3] - r2[3]),
            ],
        }
    }

    /// Construct an axis-aligned orthographic frustum enclosing `[min, max]`.
    pub fn from_aabb(bounds: Aabb) -> Self {
        Self {
            planes: [
                Plane::from_point_normal(bounds.min, Vec3::X),   // x >= min.x
                Plane::from_point_normal(bounds.max, -Vec3::X),  // x <= max.x
                Plane::from_point_normal(bounds.min, Vec3::Y),   // y >= min.y
                Plane::from_point_normal(bounds.max, -Vec3::Y),  // y <= max.y
                Plane::from_point_normal(bounds.min, Vec3::Z),   // z >= min.z
                Plane::from_point_normal(bounds.max, -Vec3::Z),  // z <= max.z
            ],
        }
    }

    /// Classify an AABB against all 6 frustum planes using positive/negative vertex tests.
    #[inline]
    pub fn test_aabb(&self, bounds: &Aabb) -> FrustumTest {
        if bounds.is_empty() {
            return FrustumTest::Outside;
        }
        let mut all_inside = true;
        for plane in &self.planes {
            let p_vertex = Vec3::new(
                if plane.normal.x >= 0.0 { bounds.max.x } else { bounds.min.x },
                if plane.normal.y >= 0.0 { bounds.max.y } else { bounds.min.y },
                if plane.normal.z >= 0.0 { bounds.max.z } else { bounds.min.z },
            );
            if plane.signed_distance(p_vertex) < 0.0 {
                return FrustumTest::Outside;
            }
            let n_vertex = Vec3::new(
                if plane.normal.x >= 0.0 { bounds.min.x } else { bounds.max.x },
                if plane.normal.y >= 0.0 { bounds.min.y } else { bounds.max.y },
                if plane.normal.z >= 0.0 { bounds.min.z } else { bounds.max.z },
            );
            if plane.signed_distance(n_vertex) < 0.0 {
                all_inside = false;
            }
        }
        if all_inside {
            FrustumTest::Inside
        } else {
            FrustumTest::Intersect
        }
    }
}

/// Flat cache-friendly BVH node (32 bytes).
#[derive(Clone, Copy, Debug)]
pub struct BvhNode {
    pub bounds: Aabb,
    /// For leaves (`count > 0`): start index into `Bvh::indices`.
    /// For internal nodes (`count == 0`): left child index (`right = left_first + 1`).
    pub left_first: u32,
    /// Number of primitives in this leaf, or `0` for an internal node.
    pub count: u32,
}

impl BvhNode {
    #[inline]
    pub const fn is_leaf(&self) -> bool {
        self.count > 0
    }
}

/// Surface-Area-Heuristic (SAH) Bounding Volume Hierarchy over 3D triangles.
#[derive(Clone, Debug)]
pub struct Bvh {
    triangles: Vec<BvhTriangle>,
    tri_bounds: Vec<Aabb>,
    indices: Vec<u32>,
    nodes: Vec<BvhNode>,
}

impl Bvh {
    /// Build a binned SAH BVH over the supplied triangles.
    pub fn build(triangles: Vec<BvhTriangle>) -> Self {
        let count = triangles.len();
        if count == 0 {
            return Self {
                triangles,
                tri_bounds: Vec::new(),
                indices: Vec::new(),
                nodes: Vec::new(),
            };
        }

        let mut tri_bounds = Vec::with_capacity(count);
        let mut centroids = Vec::with_capacity(count);
        for tri in &triangles {
            tri_bounds.push(tri.aabb());
            centroids.push(tri.centroid());
        }

        let indices: Vec<u32> = (0..count as u32).collect();
        let mut nodes = Vec::with_capacity(count * 2);

        // Push root node at index 0.
        nodes.push(BvhNode {
            bounds: Aabb::EMPTY,
            left_first: 0,
            count: count as u32,
        });

        let mut bvh = Self {
            triangles,
            tri_bounds,
            indices,
            nodes,
        };
        bvh.update_bounds(0);
        bvh.subdivide(0, &centroids, 0);
        bvh
    }

    /// Convenience constructor directly from a `sex_3d::Mesh` and world transform.
    pub fn from_mesh(mesh: &Mesh, transform: &Mat4, object_id: u32) -> Self {
        Self::build(triangles_from_mesh(mesh, transform, object_id))
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    #[inline]
    pub fn triangle_count(&self) -> usize {
        self.triangles.len()
    }

    #[inline]
    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    #[inline]
    pub fn nodes(&self) -> &[BvhNode] {
        &self.nodes
    }

    #[inline]
    pub fn triangles(&self) -> &[BvhTriangle] {
        &self.triangles
    }

    /// World-space bounding box of the entire BVH.
    #[inline]
    pub fn root_bounds(&self) -> Aabb {
        self.nodes.first().map(|n| n.bounds).unwrap_or(Aabb::EMPTY)
    }

    fn update_bounds(&mut self, node_idx: usize) {
        let node = self.nodes[node_idx];
        let first = node.left_first as usize;
        let end = first + node.count as usize;
        let mut bounds = Aabb::EMPTY;
        for &tri_idx in &self.indices[first..end] {
            bounds = bounds.union(self.tri_bounds[tri_idx as usize]);
        }
        self.nodes[node_idx].bounds = bounds;
    }

    fn subdivide(&mut self, node_idx: usize, centroids: &[Vec3], depth: usize) {
        let node = self.nodes[node_idx];
        let count = node.count as usize;
        if count <= MAX_LEAF_PRIMS || depth >= 60 {
            return;
        }

        let first = node.left_first as usize;
        let end = first + count;

        // Compute centroid bounds for binning.
        let mut cbounds = Aabb::EMPTY;
        for &tri_idx in &self.indices[first..end] {
            cbounds.grow(centroids[tri_idx as usize]);
        }
        let c_extent = cbounds.size();
        let parent_area = node.bounds.surface_area();
        if parent_area <= 1e-20 {
            return;
        }

        let leaf_cost = (count as f32) * INTERSECT_COST;
        let mut best_cost = leaf_cost;
        let mut best_axis = 0usize;
        let mut best_split_pos = 0.0f32;
        let mut found_split = false;

        // Evaluate binned SAH across X, Y, Z axes.
        for axis in 0..3 {
            let axis_min = vec3_axis(cbounds.min, axis);
            let axis_extent = vec3_axis(c_extent, axis);
            if axis_extent <= 1e-12 {
                continue;
            }

            let mut bin_bounds = [Aabb::EMPTY; SAH_BINS];
            let mut bin_counts = [0usize; SAH_BINS];
            let scale = (SAH_BINS as f32) / axis_extent;

            for &tri_idx in &self.indices[first..end] {
                let c = vec3_axis(centroids[tri_idx as usize], axis);
                let mut bin = ((c - axis_min) * scale) as usize;
                if bin >= SAH_BINS {
                    bin = SAH_BINS - 1;
                }
                bin_counts[bin] += 1;
                bin_bounds[bin] = bin_bounds[bin].union(self.tri_bounds[tri_idx as usize]);
            }

            // Prefix / suffix sweeps over the SAH_BINS - 1 split planes.
            let mut left_area = [0.0f32; SAH_BINS - 1];
            let mut left_count = [0usize; SAH_BINS - 1];
            let mut right_area = [0.0f32; SAH_BINS - 1];
            let mut right_count = [0usize; SAH_BINS - 1];

            let mut acc_bounds = Aabb::EMPTY;
            let mut acc_count = 0usize;
            for i in 0..(SAH_BINS - 1) {
                acc_count += bin_counts[i];
                acc_bounds = acc_bounds.union(bin_bounds[i]);
                left_count[i] = acc_count;
                left_area[i] = acc_bounds.surface_area();
            }

            let mut acc_bounds = Aabb::EMPTY;
            let mut acc_count = 0usize;
            for i in (0..(SAH_BINS - 1)).rev() {
                acc_count += bin_counts[i + 1];
                acc_bounds = acc_bounds.union(bin_bounds[i + 1]);
                right_count[i] = acc_count;
                right_area[i] = acc_bounds.surface_area();
            }

            let bin_width = axis_extent / (SAH_BINS as f32);
            for i in 0..(SAH_BINS - 1) {
                if left_count[i] == 0 || right_count[i] == 0 {
                    continue;
                }
                let cost = TRAVERSAL_COST
                    + ((left_area[i] * (left_count[i] as f32)
                        + right_area[i] * (right_count[i] as f32))
                        / parent_area)
                        * INTERSECT_COST;
                if cost < best_cost {
                    best_cost = cost;
                    best_axis = axis;
                    best_split_pos = axis_min + ((i + 1) as f32) * bin_width;
                    found_split = true;
                }
            }
        }

        if !found_split {
            return;
        }

        // In-place partition of `self.indices[first..end]` around `best_split_pos`.
        let mut i = first;
        let mut j = end;
        while i < j {
            let tri_idx = self.indices[i] as usize;
            if vec3_axis(centroids[tri_idx], best_axis) < best_split_pos {
                i += 1;
            } else {
                j -= 1;
                self.indices.swap(i, j);
            }
        }

        let left_count = i - first;
        if left_count == 0 || left_count == count {
            return;
        }

        let left_idx = self.nodes.len();
        let right_idx = left_idx + 1;
        self.nodes.push(BvhNode {
            bounds: Aabb::EMPTY,
            left_first: first as u32,
            count: left_count as u32,
        });
        self.nodes.push(BvhNode {
            bounds: Aabb::EMPTY,
            left_first: i as u32,
            count: (count - left_count) as u32,
        });

        // Convert current node into an internal node.
        self.nodes[node_idx].left_first = left_idx as u32;
        self.nodes[node_idx].count = 0;

        self.update_bounds(left_idx);
        self.update_bounds(right_idx);
        self.subdivide(left_idx, centroids, depth + 1);
        self.subdivide(right_idx, centroids, depth + 1);
    }

    /// O(log N) iterative raycast against the BVH using slab ray-AABB tests and
    /// Möller–Trumbore ray-triangle intersection (double-sided).
    ///
    /// Performs **zero heap allocations**.
    pub fn raycast(&self, ray: Ray, t_min: f32, t_max: f32) -> Option<RayHit> {
        if self.nodes.is_empty() || t_max < t_min {
            return None;
        }

        let inv_dir = Vec3::new(1.0 / ray.dir.x, 1.0 / ray.dir.y, 1.0 / ray.dir.z);
        let mut best_t = t_max;
        let mut best_hit: Option<RayHit> = None;

        // Check root first.
        if ray_aabb_t_near(&ray.origin, &inv_dir, &self.nodes[0].bounds, t_min, best_t).is_none() {
            return None;
        }

        let mut stack = [0usize; 64];
        let mut sp = 1usize;
        stack[0] = 0;

        while sp > 0 {
            sp -= 1;
            let node_idx = stack[sp];
            let node = self.nodes[node_idx];

            if node.is_leaf() {
                let first = node.left_first as usize;
                let end = first + node.count as usize;
                for &tri_u32 in &self.indices[first..end] {
                    let tri_index = tri_u32 as usize;
                    let tri = &self.triangles[tri_index];
                    if let Some((t, u, v, normal)) =
                        moller_trumbore(&ray, tri, t_min, best_t)
                    {
                        best_t = t;
                        best_hit = Some(RayHit {
                            t,
                            u,
                            v,
                            position: ray.point_at(t),
                            normal,
                            object_id: tri.object_id,
                            prim_id: tri.prim_id,
                            tri_index,
                        });
                    }
                }
            } else {
                let left_idx = node.left_first as usize;
                let right_idx = left_idx + 1;
                let t_left = ray_aabb_t_near(
                    &ray.origin,
                    &inv_dir,
                    &self.nodes[left_idx].bounds,
                    t_min,
                    best_t,
                );
                let t_right = ray_aabb_t_near(
                    &ray.origin,
                    &inv_dir,
                    &self.nodes[right_idx].bounds,
                    t_min,
                    best_t,
                );

                // Push farther child first so the closer child is popped and tested first.
                match (t_left, t_right) {
                    (Some(tl), Some(tr)) => {
                        if tl < tr {
                            stack[sp] = right_idx;
                            stack[sp + 1] = left_idx;
                        } else {
                            stack[sp] = left_idx;
                            stack[sp + 1] = right_idx;
                        }
                        sp += 2;
                    }
                    (Some(_), None) => {
                        stack[sp] = left_idx;
                        sp += 1;
                    }
                    (None, Some(_)) => {
                        stack[sp] = right_idx;
                        sp += 1;
                    }
                    (None, None) => {}
                }
            }
        }

        best_hit
    }

    /// Reference O(N) brute-force raycast over all triangles (useful for parity verification).
    pub fn raycast_brute_force(&self, ray: Ray, t_min: f32, t_max: f32) -> Option<RayHit> {
        let mut best_t = t_max;
        let mut best_hit: Option<RayHit> = None;
        for (tri_index, tri) in self.triangles.iter().enumerate() {
            if let Some((t, u, v, normal)) = moller_trumbore(&ray, tri, t_min, best_t) {
                best_t = t;
                best_hit = Some(RayHit {
                    t,
                    u,
                    v,
                    position: ray.point_at(t),
                    normal,
                    object_id: tri.object_id,
                    prim_id: tri.prim_id,
                    tri_index,
                });
            }
        }
        best_hit
    }

    /// 6-plane view-frustum culling over the BVH.
    ///
    /// Appends indices of all triangles whose AABBs are inside or intersecting `frustum`
    /// into `out_tri_indices`. Entire subtrees outside any plane are rejected in O(1),
    /// and entire subtrees strictly inside all 6 planes are accepted without further plane tests.
    pub fn frustum_cull(&self, frustum: &Frustum, out_tri_indices: &mut Vec<usize>) {
        if self.nodes.is_empty() {
            return;
        }
        let mut stack = [(0usize, false); 64];
        let mut sp = 1usize;
        stack[0] = (0, false);

        while sp > 0 {
            sp -= 1;
            let (node_idx, fully_inside) = stack[sp];
            let node = self.nodes[node_idx];

            let child_inside = if fully_inside {
                true
            } else {
                match frustum.test_aabb(&node.bounds) {
                    FrustumTest::Outside => continue,
                    FrustumTest::Inside => true,
                    FrustumTest::Intersect => false,
                }
            };

            if node.is_leaf() {
                let first = node.left_first as usize;
                let end = first + node.count as usize;
                if child_inside {
                    for &tri_u32 in &self.indices[first..end] {
                        out_tri_indices.push(tri_u32 as usize);
                    }
                } else {
                    for &tri_u32 in &self.indices[first..end] {
                        let tri_idx = tri_u32 as usize;
                        if frustum.test_aabb(&self.tri_bounds[tri_idx]) != FrustumTest::Outside {
                            out_tri_indices.push(tri_idx);
                        }
                    }
                }
            } else {
                let left_idx = node.left_first as usize;
                let right_idx = left_idx + 1;
                stack[sp] = (right_idx, child_inside);
                stack[sp + 1] = (left_idx, child_inside);
                sp += 2;
            }
        }
    }

    /// Return sorted, deduplicated `object_id`s visible inside `frustum`.
    pub fn frustum_cull_objects(&self, frustum: &Frustum) -> Vec<u32> {
        let mut tris = Vec::new();
        self.frustum_cull(frustum, &mut tris);
        let mut objects: Vec<u32> = tris
            .into_iter()
            .map(|idx| self.triangles[idx].object_id)
            .collect();
        objects.sort_unstable();
        objects.dedup();
        objects
    }
}

#[inline]
fn vec3_axis(v: Vec3, axis: usize) -> f32 {
    match axis {
        0 => v.x,
        1 => v.y,
        _ => v.z,
    }
}

/// Slab-method ray-AABB intersection returning `Some(t_near)` if the ray intersects
/// `bounds` within `[t_min, t_max]`.
#[inline]
fn ray_aabb_t_near(
    origin: &Vec3,
    inv_dir: &Vec3,
    bounds: &Aabb,
    t_min: f32,
    t_max: f32,
) -> Option<f32> {
    let mut tmin = t_min;
    let mut tmax = t_max;
    for (o, inv, lo, hi) in [
        (origin.x, inv_dir.x, bounds.min.x, bounds.max.x),
        (origin.y, inv_dir.y, bounds.min.y, bounds.max.y),
        (origin.z, inv_dir.z, bounds.min.z, bounds.max.z),
    ] {
        if inv.is_infinite() {
            // Ray parallel to this slab: inside it or never (avoids 0 * inf = NaN when the
            // origin lies on the boundary).
            if o < lo || o > hi {
                return None;
            }
            continue;
        }
        let t1 = (lo - o) * inv;
        let t2 = (hi - o) * inv;
        tmin = tmin.max(t1.min(t2));
        tmax = tmax.min(t1.max(t2));
    }

    if tmax >= tmin {
        Some(tmin)
    } else {
        None
    }
}

/// Double-sided Möller–Trumbore ray-triangle intersection.
#[inline]
fn moller_trumbore(
    ray: &Ray,
    tri: &BvhTriangle,
    t_min: f32,
    t_max: f32,
) -> Option<(f32, f32, f32, Vec3)> {
    let e1 = tri.v1 - tri.v0;
    let e2 = tri.v2 - tri.v0;
    let pvec = ray.dir.cross(e2);
    let det = e1.dot(pvec);
    if det.abs() < RAY_EPSILON {
        return None;
    }
    let inv_det = 1.0 / det;
    let tvec = ray.origin - tri.v0;
    let u = tvec.dot(pvec) * inv_det;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let qvec = tvec.cross(e1);
    let v = ray.dir.dot(qvec) * inv_det;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let t = e2.dot(qvec) * inv_det;
    if t < t_min || t > t_max {
        return None;
    }
    let normal = e1.cross(e2).normalize();
    Some((t, u, v, normal))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Deterministic xorshift64 PRNG for reproducible scene and ray generation.
    struct Rng(u64);
    impl Rng {
        fn next_u64(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }
        fn next_f32(&mut self) -> f32 {
            ((self.next_u64() >> 40) as f32) / ((1u32 << 24) as f32)
        }
        fn range(&mut self, lo: f32, hi: f32) -> f32 {
            lo + (hi - lo) * self.next_f32()
        }
    }

    fn build_dense_test_scene(tri_count: usize) -> Vec<BvhTriangle> {
        let mut rng = Rng(0x5eed_c0de_1234_5678);
        let mut tris = Vec::with_capacity(tri_count);
        for i in 0..tri_count {
            let cx = rng.range(-25.0, 25.0);
            let cy = rng.range(-25.0, 25.0);
            let cz = rng.range(-25.0, 25.0);
            let center = Vec3::new(cx, cy, cz);
            let v0 = center + Vec3::new(rng.range(-1.5, 1.5), rng.range(-1.5, 1.5), rng.range(-1.5, 1.5));
            let v1 = center + Vec3::new(rng.range(-1.5, 1.5), rng.range(-1.5, 1.5), rng.range(-1.5, 1.5));
            let v2 = center + Vec3::new(rng.range(-1.5, 1.5), rng.range(-1.5, 1.5), rng.range(-1.5, 1.5));
            tris.push(BvhTriangle::new(v0, v1, v2, (i / 16) as u32, i as u32));
        }
        tris
    }

    #[test]
    fn axis_parallel_ray_on_aabb_boundary_still_hits() {
        // The ray has zero x and y direction and its origin's x lies on the triangle's
        // bounding-box face (x = 0): the slab test must not turn 0 * inf into NaN.
        let tri = BvhTriangle::new(
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(1.0, 0.0, 0.0),
            Vec3::new(0.0, 1.0, 0.0),
            0,
            0,
        );
        let bvh = Bvh::build(vec![tri]);
        let ray = Ray::new(Vec3::new(0.0, 0.25, 1.0), Vec3::new(0.0, 0.0, -1.0));
        let brute = bvh.raycast_brute_force(ray, 0.0, 10.0).expect("brute-force hit");
        let fast = bvh.raycast(ray, 0.0, 10.0).expect("BVH hit");
        assert!((fast.t - 1.0).abs() < 1e-5 && (brute.t - 1.0).abs() < 1e-5);
        // Parallel and outside the slab: no hit.
        let miss = Ray::new(Vec3::new(-0.5, 0.25, 1.0), Vec3::new(0.0, 0.0, -1.0));
        assert!(bvh.raycast(miss, 0.0, 10.0).is_none());
    }

    #[test]
    fn sah_bvh_raycast_exact_parity_with_brute_force() {
        let tris = build_dense_test_scene(1200);
        let bvh = Bvh::build(tris);
        assert!(bvh.node_count() > 1);

        let mut rng = Rng(0xbeef_cafe_9876_5432);
        let mut hits = 0usize;
        let mut misses = 0usize;

        for _ in 0..400 {
            let origin = Vec3::new(rng.range(-35.0, 35.0), rng.range(-35.0, 35.0), rng.range(-35.0, 35.0));
            let target = Vec3::new(rng.range(-20.0, 20.0), rng.range(-20.0, 20.0), rng.range(-20.0, 20.0));
            let dir = (target - origin).normalize();
            let ray = Ray::new(origin, dir);

            let fast = bvh.raycast(ray, 1e-4, 1e6);
            let brute = bvh.raycast_brute_force(ray, 1e-4, 1e6);

            match (fast, brute) {
                (Some(fh), Some(bh)) => {
                    hits += 1;
                    assert!(
                        (fh.t - bh.t).abs() < 1e-4,
                        "t mismatch: bvh={} vs brute={}",
                        fh.t,
                        bh.t
                    );
                    assert_eq!(fh.tri_index, bh.tri_index);
                    assert_eq!(fh.object_id, bh.object_id);
                    assert_eq!(fh.prim_id, bh.prim_id);
                }
                (None, None) => misses += 1,
                (f, b) => panic!("raycast parity mismatch: bvh={:?}, brute={:?}", f, b),
            }
        }
        assert!(hits > 50, "expected substantial ray hits, got {}", hits);
        assert!(misses > 10, "expected some ray misses, got {}", misses);
    }

    #[test]
    fn raycast_edge_cases_empty_single_and_axis_aligned() {
        // Empty BVH.
        let empty = Bvh::build(Vec::new());
        assert!(empty.is_empty());
        assert!(empty.raycast(Ray::new(Vec3::ZERO, Vec3::Z), 0.0, 100.0).is_none());

        // Single triangle on z = 5 plane, axis-aligned ray (dx=0, dy=0, dz=1).
        let tri = BvhTriangle::new(
            Vec3::new(-1.0, -1.0, 5.0),
            Vec3::new(1.0, -1.0, 5.0),
            Vec3::new(0.0, 1.0, 5.0),
            7,
            99,
        );
        let bvh = Bvh::build(vec![tri]);

        let hit = bvh
            .raycast(Ray::new(Vec3::new(0.0, 0.0, 0.0), Vec3::Z), 0.0, 100.0)
            .expect("axis-aligned ray must hit");
        assert!((hit.t - 5.0).abs() < 1e-6);
        assert_eq!(hit.object_id, 7);
        assert_eq!(hit.prim_id, 99);

        // Clamped t_max before triangle misses.
        assert!(bvh
            .raycast(Ray::new(Vec3::ZERO, Vec3::Z), 0.0, 4.9)
            .is_none());

        // Clamped t_min after triangle misses.
        assert!(bvh
            .raycast(Ray::new(Vec3::ZERO, Vec3::Z), 5.1, 100.0)
            .is_none());
    }

    #[test]
    fn frustum_cull_matches_brute_force_across_all_six_planes() {
        let mut tris = build_dense_test_scene(800);

        // Add explicit sentinel triangles: 1 strictly inside, 6 outside each plane, 1 straddling.
        let make_tri = |c: Vec3, obj: u32| {
            BvhTriangle::new(
                c + Vec3::new(-0.2, -0.2, 0.0),
                c + Vec3::new(0.2, -0.2, 0.0),
                c + Vec3::new(0.0, 0.2, 0.0),
                obj,
                obj,
            )
        };
        tris.push(make_tri(Vec3::new(0.0, 0.0, 0.0), 10_000)); // inside
        tris.push(make_tri(Vec3::new(-15.0, 0.0, 0.0), 10_001)); // outside -X (left)
        tris.push(make_tri(Vec3::new(15.0, 0.0, 0.0), 10_002)); // outside +X (right)
        tris.push(make_tri(Vec3::new(0.0, -15.0, 0.0), 10_003)); // outside -Y (bottom)
        tris.push(make_tri(Vec3::new(0.0, 15.0, 0.0), 10_004)); // outside +Y (top)
        tris.push(make_tri(Vec3::new(0.0, 0.0, -15.0), 10_005)); // outside -Z (near)
        tris.push(make_tri(Vec3::new(0.0, 0.0, 15.0), 10_006)); // outside +Z (far)
        tris.push(make_tri(Vec3::new(10.0, 0.0, 0.0), 10_007)); // straddling +X

        let bvh = Bvh::build(tris);

        // Frustum box [-10, 10]^3.
        let frustum = Frustum::from_aabb(Aabb {
            min: Vec3::splat(-10.0),
            max: Vec3::splat(10.0),
        });

        let mut bvh_vis = Vec::new();
        bvh.frustum_cull(&frustum, &mut bvh_vis);
        bvh_vis.sort_unstable();

        // Brute-force AABB frustum test.
        let mut brute_vis = Vec::new();
        for (idx, tri) in bvh.triangles().iter().enumerate() {
            if frustum.test_aabb(&tri.aabb()) != FrustumTest::Outside {
                brute_vis.push(idx);
            }
        }
        brute_vis.sort_unstable();

        assert_eq!(bvh_vis, brute_vis);

        // Verify sentinel object visibility.
        let vis_objs = bvh.frustum_cull_objects(&frustum);
        assert!(vis_objs.contains(&10_000)); // inside
        assert!(vis_objs.contains(&10_007)); // straddling
        for excluded in 10_001..=10_006 {
            assert!(
                !vis_objs.contains(&excluded),
                "sentinel {} should have been culled",
                excluded
            );
        }
    }

    #[test]
    fn frustum_from_view_proj_matrix_culls_correctly() {
        // Simple orthographic-like view-proj matrix mapping [-5, 5]^3 -> [-1, 1]^3.
        let vp = Mat4::from_trs(Vec3::ZERO, sex_3d::math::Quat::IDENTITY, Vec3::splat(0.2));
        let frustum = Frustum::from_view_proj(&vp);

        let inside = Aabb {
            min: Vec3::splat(-1.0),
            max: Vec3::splat(1.0),
        };
        let outside = Aabb {
            min: Vec3::new(6.0, 0.0, 0.0),
            max: Vec3::new(8.0, 1.0, 1.0),
        };
        let straddle = Aabb {
            min: Vec3::new(4.0, 0.0, 0.0),
            max: Vec3::new(6.0, 1.0, 1.0),
        };

        assert_eq!(frustum.test_aabb(&inside), FrustumTest::Inside);
        assert_eq!(frustum.test_aabb(&outside), FrustumTest::Outside);
        assert_eq!(frustum.test_aabb(&straddle), FrustumTest::Intersect);
    }

    #[test]
    fn bvh_from_sex_3d_mesh_picks_cube() {
        let cube = sex_3d::primitives::cube(2.0);
        let bvh = Bvh::from_mesh(&cube, &Mat4::IDENTITY, 42);
        assert_eq!(bvh.triangle_count(), 12);

        let hit = bvh
            .raycast(Ray::new(Vec3::new(0.0, 0.0, 5.0), -Vec3::Z), 0.0, 100.0)
            .expect("ray aimed at origin must hit unit cube");
        assert_eq!(hit.object_id, 42);
        assert!((hit.t - 4.0).abs() < 1e-5);
    }
}
