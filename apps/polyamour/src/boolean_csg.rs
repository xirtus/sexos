// SPDX-License-Identifier: GPL-3.0-only
//! 3D BSP-Tree Boolean Constructive Solid Geometry (CSG) Engine.
//!
//! Pure-Rust BSP-tree CSG implementation for Polyamour supporting:
//! - Exact plane classification and polygon splitting (`Coplanar`, `Front`,
//!   `Back`, `Spanning`) with configurable epsilon and `f64` intersection math.
//! - Closed-solid boolean operations: [`CsgSolid::union`],
//!   [`CsgSolid::subtract`], and [`CsgSolid::intersect`].
//! - Built-in outward-CCW primitive constructors: [`CsgSolid::box_solid`],
//!   [`CsgSolid::sphere_solid`], and [`CsgSolid::cylinder_solid`].
//! - Triangle-mesh export ([`CsgSolid::to_triangles`], [`CsgSolid::to_sex3d`])
//!   plus signed-volume and AABB verification helpers.

use core::f32::consts::{PI, TAU};

use sex_3d::math::{Aabb, Vec3};
use sex_3d::mesh::{Face, Mesh};

/// Default geometric tolerance for BSP plane classification and splitting.
pub const DEFAULT_EPSILON: f32 = 1e-5;

/// Relative position of a point or polygon with respect to a [`CsgPlane`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaneClassification {
    Coplanar,
    Front,
    Back,
    Spanning,
}

/// Oriented 3D plane defined by `normal.dot(p) = w`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CsgPlane {
    pub normal: Vec3,
    pub w: f32,
}

impl CsgPlane {
    /// Construct a plane from unit normal and signed offset `w = normal.dot(p)`.
    pub fn new(normal: Vec3, w: f32) -> Self {
        Self { normal, w }
    }

    /// Construct a plane from three non-collinear CCW points.
    pub fn from_points(a: Vec3, b: Vec3, c: Vec3) -> Option<Self> {
        let ab = b - a;
        let ac = c - a;
        let cross = ab.cross(ac);
        let len = cross.length();
        if len <= 1e-12 {
            return None;
        }
        let normal = cross / len;
        let w = normal.dot(a);
        Some(Self { normal, w })
    }

    /// Signed distance from point `p` to this plane (computed in `f64` for stability).
    #[inline]
    pub fn signed_distance(&self, p: Vec3) -> f64 {
        (self.normal.x as f64) * (p.x as f64)
            + (self.normal.y as f64) * (p.y as f64)
            + (self.normal.z as f64) * (p.z as f64)
            - (self.w as f64)
    }

    /// Flip plane orientation in place.
    pub fn flip(&mut self) {
        self.normal = -self.normal;
        self.w = -self.w;
    }

    /// Return a flipped copy of this plane.
    pub fn flipped(self) -> Self {
        Self {
            normal: -self.normal,
            w: -self.w,
        }
    }

    /// Classify a single point against this plane using tolerance `eps`.
    #[inline]
    pub fn classify_point(&self, p: Vec3, eps: f32) -> PlaneClassification {
        let d = self.signed_distance(p);
        let e = eps as f64;
        if d < -e {
            PlaneClassification::Back
        } else if d > e {
            PlaneClassification::Front
        } else {
            PlaneClassification::Coplanar
        }
    }

    /// Classify an entire polygon against this plane using tolerance `eps`.
    pub fn classify_polygon(&self, poly: &CsgPolygon, eps: f32) -> PlaneClassification {
        let mut has_front = false;
        let mut has_back = false;
        for &v in &poly.vertices {
            match self.classify_point(v, eps) {
                PlaneClassification::Front => has_front = true,
                PlaneClassification::Back => has_back = true,
                PlaneClassification::Coplanar | PlaneClassification::Spanning => {}
            }
        }
        match (has_front, has_back) {
            (false, false) => PlaneClassification::Coplanar,
            (true, false) => PlaneClassification::Front,
            (false, true) => PlaneClassification::Back,
            (true, true) => PlaneClassification::Spanning,
        }
    }

    /// Split `poly` by `self` using tolerance `eps`, pushing resulting fragments
    /// into the appropriate output bucket.
    pub fn split_polygon(
        &self,
        poly: &CsgPolygon,
        eps: f32,
        coplanar_front: &mut Vec<CsgPolygon>,
        coplanar_back: &mut Vec<CsgPolygon>,
        front: &mut Vec<CsgPolygon>,
        back: &mut Vec<CsgPolygon>,
    ) {
        if poly.vertices.len() < 3 {
            return;
        }
        let n = poly.vertices.len();
        let mut types = Vec::with_capacity(n);
        let mut has_front = false;
        let mut has_back = false;

        for &v in &poly.vertices {
            let t = self.classify_point(v, eps);
            match t {
                PlaneClassification::Front => has_front = true,
                PlaneClassification::Back => has_back = true,
                PlaneClassification::Coplanar | PlaneClassification::Spanning => {}
            }
            types.push(t);
        }

        match (has_front, has_back) {
            (false, false) => {
                if self.normal.dot(poly.plane.normal) > 0.0 {
                    coplanar_front.push(poly.clone());
                } else {
                    coplanar_back.push(poly.clone());
                }
            }
            (true, false) => {
                front.push(poly.clone());
            }
            (false, true) => {
                back.push(poly.clone());
            }
            (true, true) => {
                let mut f_verts = Vec::with_capacity(n + 1);
                let mut b_verts = Vec::with_capacity(n + 1);

                for i in 0..n {
                    let j = (i + 1) % n;
                    let ti = types[i];
                    let tj = types[j];
                    let vi = poly.vertices[i];
                    let vj = poly.vertices[j];

                    if ti != PlaneClassification::Back {
                        push_dedup(&mut f_verts, vi, eps);
                    }
                    if ti != PlaneClassification::Front {
                        push_dedup(&mut b_verts, vi, eps);
                    }

                    if (ti == PlaneClassification::Front && tj == PlaneClassification::Back)
                        || (ti == PlaneClassification::Back && tj == PlaneClassification::Front)
                    {
                        let di = self.signed_distance(vi);
                        let dj = self.signed_distance(vj);
                        let denom = dj - di;
                        let t = if denom.abs() > 1e-18 {
                            (-di / denom).clamp(0.0, 1.0)
                        } else {
                            0.5
                        };
                        let ix = (vi.x as f64 + (vj.x as f64 - vi.x as f64) * t) as f32;
                        let iy = (vi.y as f64 + (vj.y as f64 - vi.y as f64) * t) as f32;
                        let iz = (vi.z as f64 + (vj.z as f64 - vi.z as f64) * t) as f32;
                        let v = Vec3::new(ix, iy, iz);
                        push_dedup(&mut f_verts, v, eps);
                        push_dedup(&mut b_verts, v, eps);
                    }
                }

                trim_closing_dup(&mut f_verts, eps);
                trim_closing_dup(&mut b_verts, eps);

                if f_verts.len() >= 3 {
                    front.push(CsgPolygon {
                        vertices: f_verts,
                        plane: poly.plane,
                    });
                }
                if b_verts.len() >= 3 {
                    back.push(CsgPolygon {
                        vertices: b_verts,
                        plane: poly.plane,
                    });
                }
            }
        }
    }
}

#[inline]
fn push_dedup(verts: &mut Vec<Vec3>, v: Vec3, eps: f32) {
    let thresh = (eps * 0.1).max(1e-7);
    if let Some(&last) = verts.last() {
        if last.approx_eq(v, thresh) {
            return;
        }
    }
    verts.push(v);
}

#[inline]
fn trim_closing_dup(verts: &mut Vec<Vec3>, eps: f32) {
    let thresh = (eps * 0.1).max(1e-7);
    while verts.len() > 1 && verts.first().unwrap().approx_eq(*verts.last().unwrap(), thresh) {
        verts.pop();
    }
}

/// Convex planar polygon with CCW vertices and cached supporting [`CsgPlane`].
#[derive(Clone, Debug, PartialEq)]
pub struct CsgPolygon {
    pub vertices: Vec<Vec3>,
    pub plane: CsgPlane,
}

impl CsgPolygon {
    /// Construct a polygon from CCW vertices, deriving its supporting plane via Newell's method.
    pub fn from_vertices(vertices: Vec<Vec3>) -> Option<Self> {
        let k = vertices.len();
        if k < 3 {
            return None;
        }
        // Compute robust polygon normal via Newell's method so collinear first edges don't fail.
        let mut n = Vec3::ZERO;
        for i in 0..k {
            let a = vertices[i];
            let b = vertices[(i + 1) % k];
            n.x += (a.y - b.y) * (a.z + b.z);
            n.y += (a.z - b.z) * (a.x + b.x);
            n.z += (a.x - b.x) * (a.y + b.y);
        }
        let len = n.length();
        if len <= 1e-12 {
            return None;
        }
        let normal = n / len;
        let w = normal.dot(vertices[0]);
        Some(Self {
            vertices,
            plane: CsgPlane::new(normal, w),
        })
    }

    /// Flip winding order and plane orientation in place.
    pub fn flip(&mut self) {
        self.vertices.reverse();
        self.plane.flip();
    }
}

/// Binary Space Partitioning (BSP) tree node used to classify and clip solid surfaces.
#[derive(Clone, Debug, Default)]
pub struct BspNode {
    pub plane: Option<CsgPlane>,
    pub front: Option<Box<BspNode>>,
    pub back: Option<Box<BspNode>>,
    pub polygons: Vec<CsgPolygon>,
}

impl BspNode {
    /// Create an empty BSP node.
    pub fn new() -> Self {
        Self::default()
    }

    /// Build a BSP tree from a slice of polygons using tolerance `eps`.
    pub fn from_polygons(polygons: &[CsgPolygon], eps: f32) -> Self {
        let mut node = Self::new();
        node.build(polygons, eps);
        node
    }

    /// Insert `polygons` into this BSP subtree, splitting across node planes.
    pub fn build(&mut self, polygons: &[CsgPolygon], eps: f32) {
        if polygons.is_empty() {
            return;
        }
        if self.plane.is_none() {
            // Middle polygon avoids worst-case O(N^2) depth on ordered curved strips.
            self.plane = Some(polygons[polygons.len() / 2].plane);
        }
        let plane = self.plane.unwrap();

        let mut coplanar_front = Vec::new();
        let mut coplanar_back = Vec::new();
        let mut front = Vec::new();
        let mut back = Vec::new();
        for poly in polygons {
            plane.split_polygon(
                poly,
                eps,
                &mut coplanar_front,
                &mut coplanar_back,
                &mut front,
                &mut back,
            );
        }
        self.polygons.extend(coplanar_front);
        self.polygons.extend(coplanar_back);

        if !front.is_empty() {
            self.front
                .get_or_insert_with(|| Box::new(BspNode::new()))
                .build(&front, eps);
        }
        if !back.is_empty() {
            self.back
                .get_or_insert_with(|| Box::new(BspNode::new()))
                .build(&back, eps);
        }
    }

    /// Invert solid and empty space across this entire BSP tree.
    pub fn invert(&mut self) {
        for poly in &mut self.polygons {
            poly.flip();
        }
        if let Some(ref mut plane) = self.plane {
            plane.flip();
        }
        if let Some(ref mut front) = self.front {
            front.invert();
        }
        if let Some(ref mut back) = self.back {
            back.invert();
        }
        core::mem::swap(&mut self.front, &mut self.back);
    }

    /// Recursively remove all parts of `polygons` that lie inside this BSP solid.
    pub fn clip_polygons(&self, polygons: &[CsgPolygon], eps: f32) -> Vec<CsgPolygon> {
        let Some(plane) = self.plane else {
            return polygons.to_vec();
        };

        let mut coplanar_front = Vec::new();
        let mut coplanar_back = Vec::new();
        let mut front = Vec::new();
        let mut back = Vec::new();
        for poly in polygons {
            plane.split_polygon(
                poly,
                eps,
                &mut coplanar_front,
                &mut coplanar_back,
                &mut front,
                &mut back,
            );
        }
        front.extend(coplanar_front);
        back.extend(coplanar_back);

        if let Some(ref f_node) = self.front {
            front = f_node.clip_polygons(&front, eps);
        }
        if let Some(ref b_node) = self.back {
            back = b_node.clip_polygons(&back, eps);
        } else {
            back.clear();
        }

        front.extend(back);
        front
    }

    /// Remove all polygons in `self` that are inside `bsp`.
    pub fn clip_to(&mut self, bsp: &BspNode, eps: f32) {
        self.polygons = bsp.clip_polygons(&self.polygons, eps);
        if let Some(ref mut front) = self.front {
            front.clip_to(bsp, eps);
        }
        if let Some(ref mut back) = self.back {
            back.clip_to(bsp, eps);
        }
    }

    /// Collect all polygons stored in this BSP subtree.
    pub fn all_polygons(&self) -> Vec<CsgPolygon> {
        let mut out = self.polygons.clone();
        if let Some(ref front) = self.front {
            out.extend(front.all_polygons());
        }
        if let Some(ref back) = self.back {
            out.extend(back.all_polygons());
        }
        out
    }
}

/// Closed 3D solid represented by boundary [`CsgPolygon`]s with configurable BSP epsilon.
#[derive(Clone, Debug)]
pub struct CsgSolid {
    pub polygons: Vec<CsgPolygon>,
    pub epsilon: f32,
}

impl Default for CsgSolid {
    fn default() -> Self {
        Self::empty()
    }
}

impl CsgSolid {
    /// Create an empty CSG solid with [`DEFAULT_EPSILON`].
    pub fn empty() -> Self {
        Self {
            polygons: Vec::new(),
            epsilon: DEFAULT_EPSILON,
        }
    }

    /// Create a CSG solid from polygons with [`DEFAULT_EPSILON`].
    pub fn from_polygons(polygons: Vec<CsgPolygon>) -> Self {
        Self {
            polygons,
            epsilon: DEFAULT_EPSILON,
        }
    }

    /// Create a CSG solid from polygons with an explicit BSP epsilon.
    pub fn from_polygons_with_eps(polygons: Vec<CsgPolygon>, epsilon: f32) -> Self {
        Self {
            polygons,
            epsilon: epsilon.max(1e-9),
        }
    }

    /// Return a copy of this solid with a custom BSP epsilon.
    pub fn with_epsilon(mut self, epsilon: f32) -> Self {
        self.epsilon = epsilon.max(1e-9);
        self
    }

    /// Whether the solid contains no polygons.
    pub fn is_empty(&self) -> bool {
        self.polygons.is_empty()
    }

    /// Boolean union: `self ∪ other`.
    pub fn union(&self, other: &CsgSolid) -> CsgSolid {
        let eps = self.epsilon.max(other.epsilon);
        if self.polygons.is_empty() {
            return other.clone().with_epsilon(eps);
        }
        if other.polygons.is_empty() {
            return self.clone().with_epsilon(eps);
        }
        let mut a = BspNode::from_polygons(&self.polygons, eps);
        let mut b = BspNode::from_polygons(&other.polygons, eps);
        a.clip_to(&b, eps);
        b.clip_to(&a, eps);
        b.invert();
        b.clip_to(&a, eps);
        b.invert();
        a.build(&b.all_polygons(), eps);
        CsgSolid::from_polygons_with_eps(a.all_polygons(), eps)
    }

    /// Boolean difference: `self \ other`.
    pub fn subtract(&self, other: &CsgSolid) -> CsgSolid {
        let eps = self.epsilon.max(other.epsilon);
        if self.polygons.is_empty() {
            return CsgSolid::from_polygons_with_eps(Vec::new(), eps);
        }
        if other.polygons.is_empty() {
            return self.clone().with_epsilon(eps);
        }
        let mut a = BspNode::from_polygons(&self.polygons, eps);
        let mut b = BspNode::from_polygons(&other.polygons, eps);
        a.invert();
        a.clip_to(&b, eps);
        b.clip_to(&a, eps);
        b.invert();
        b.clip_to(&a, eps);
        b.invert();
        a.build(&b.all_polygons(), eps);
        a.invert();
        CsgSolid::from_polygons_with_eps(a.all_polygons(), eps)
    }

    /// Boolean intersection: `self ∩ other`.
    pub fn intersect(&self, other: &CsgSolid) -> CsgSolid {
        let eps = self.epsilon.max(other.epsilon);
        if self.polygons.is_empty() || other.polygons.is_empty() {
            return CsgSolid::from_polygons_with_eps(Vec::new(), eps);
        }
        let mut a = BspNode::from_polygons(&self.polygons, eps);
        let mut b = BspNode::from_polygons(&other.polygons, eps);
        a.invert();
        b.clip_to(&a, eps);
        b.invert();
        a.clip_to(&b, eps);
        b.clip_to(&a, eps);
        a.build(&b.all_polygons(), eps);
        a.invert();
        CsgSolid::from_polygons_with_eps(a.all_polygons(), eps)
    }

    /// Construct an axis-aligned box centered at `center` with `half_extents` (`hx, hy, hz > 0`).
    pub fn box_solid(center: Vec3, half_extents: Vec3) -> Self {
        let hx = half_extents.x.abs();
        let hy = half_extents.y.abs();
        let hz = half_extents.z.abs();
        if hx <= 0.0 || hy <= 0.0 || hz <= 0.0 {
            return Self::empty();
        }
        let (cx, cy, cz) = (center.x, center.y, center.z);
        let faces = [
            // +X
            vec![
                Vec3::new(cx + hx, cy - hy, cz - hz),
                Vec3::new(cx + hx, cy + hy, cz - hz),
                Vec3::new(cx + hx, cy + hy, cz + hz),
                Vec3::new(cx + hx, cy - hy, cz + hz),
            ],
            // -X
            vec![
                Vec3::new(cx - hx, cy - hy, cz + hz),
                Vec3::new(cx - hx, cy + hy, cz + hz),
                Vec3::new(cx - hx, cy + hy, cz - hz),
                Vec3::new(cx - hx, cy - hy, cz - hz),
            ],
            // +Y
            vec![
                Vec3::new(cx - hx, cy + hy, cz - hz),
                Vec3::new(cx - hx, cy + hy, cz + hz),
                Vec3::new(cx + hx, cy + hy, cz + hz),
                Vec3::new(cx + hx, cy + hy, cz - hz),
            ],
            // -Y
            vec![
                Vec3::new(cx - hx, cy - hy, cz + hz),
                Vec3::new(cx - hx, cy - hy, cz - hz),
                Vec3::new(cx + hx, cy - hy, cz - hz),
                Vec3::new(cx + hx, cy - hy, cz + hz),
            ],
            // +Z
            vec![
                Vec3::new(cx - hx, cy - hy, cz + hz),
                Vec3::new(cx + hx, cy - hy, cz + hz),
                Vec3::new(cx + hx, cy + hy, cz + hz),
                Vec3::new(cx - hx, cy + hy, cz + hz),
            ],
            // -Z
            vec![
                Vec3::new(cx - hx, cy + hy, cz - hz),
                Vec3::new(cx + hx, cy + hy, cz - hz),
                Vec3::new(cx + hx, cy - hy, cz - hz),
                Vec3::new(cx - hx, cy - hy, cz - hz),
            ],
        ];
        let polygons = faces
            .into_iter()
            .filter_map(CsgPolygon::from_vertices)
            .collect();
        Self::from_polygons(polygons)
    }

    /// Construct a UV sphere centered at `center` with `radius`, `slices >= 3`, `stacks >= 2`.
    pub fn sphere_solid(center: Vec3, radius: f32, slices: u32, stacks: u32) -> Self {
        let r = radius.abs();
        if r <= 0.0 {
            return Self::empty();
        }
        let slices = slices.max(3);
        let stacks = stacks.max(2);

        let pt = |theta: f32, phi: f32| -> Vec3 {
            let sin_p = phi.sin();
            Vec3::new(
                center.x + r * sin_p * theta.cos(),
                center.y + r * phi.cos(),
                center.z + r * sin_p * theta.sin(),
            )
        };

        let mut polygons = Vec::with_capacity((slices * stacks) as usize);
        for i in 0..slices {
            let t0 = TAU * (i as f32) / (slices as f32);
            let t1 = TAU * ((i + 1) as f32) / (slices as f32);
            for j in 0..stacks {
                let p0 = PI * (j as f32) / (stacks as f32);
                let p1 = PI * ((j + 1) as f32) / (stacks as f32);

                let verts = if j == 0 {
                    // North pole cap triangle (outward +Y)
                    vec![pt(0.0, 0.0), pt(t1, p1), pt(t0, p1)]
                } else if j == stacks - 1 {
                    // South pole cap triangle (outward -Y)
                    vec![pt(t0, p0), pt(t1, p0), pt(0.0, PI)]
                } else {
                    // Equatorial band quad (outward radial)
                    vec![pt(t0, p0), pt(t1, p0), pt(t1, p1), pt(t0, p1)]
                };
                if let Some(poly) = CsgPolygon::from_vertices(verts) {
                    polygons.push(poly);
                }
            }
        }
        Self::from_polygons(polygons)
    }

    /// Construct a closed cylinder from `start` to `end` with `radius` and `slices >= 3`.
    pub fn cylinder_solid(start: Vec3, end: Vec3, radius: f32, slices: u32) -> Self {
        let r = radius.abs();
        let ray = end - start;
        if r <= 0.0 || ray.length() <= 1e-8 {
            return Self::empty();
        }
        let slices = slices.max(3);
        let axis_z = ray.normalize();
        let axis_x = axis_z.any_orthonormal();
        let axis_y = axis_z.cross(axis_x).normalize();

        let ring_pt = |base: Vec3, theta: f32| -> Vec3 {
            base + (axis_x * theta.cos() + axis_y * theta.sin()) * r
        };

        let mut polygons = Vec::with_capacity((slices * 3) as usize);
        for i in 0..slices {
            let t0 = TAU * (i as f32) / (slices as f32);
            let t1 = TAU * ((i + 1) as f32) / (slices as f32);
            let b0 = ring_pt(start, t0);
            let b1 = ring_pt(start, t1);
            let u0 = ring_pt(end, t0);
            let u1 = ring_pt(end, t1);

            // Bottom cap (-axis_z)
            if let Some(p) = CsgPolygon::from_vertices(vec![start, b1, b0]) {
                polygons.push(p);
            }
            // Top cap (+axis_z)
            if let Some(p) = CsgPolygon::from_vertices(vec![end, u0, u1]) {
                polygons.push(p);
            }
            // Side wall (outward radial)
            if let Some(p) = CsgPolygon::from_vertices(vec![b0, b1, u1, u0]) {
                polygons.push(p);
            }
        }
        Self::from_polygons(polygons)
    }

    /// Export the solid's boundary polygons as fan-triangulated 3D triangles.
    pub fn to_triangles(&self) -> Vec<[Vec3; 3]> {
        let mut tris = Vec::new();
        for poly in &self.polygons {
            if poly.vertices.len() < 3 {
                continue;
            }
            let v0 = poly.vertices[0];
            for i in 1..(poly.vertices.len() - 1) {
                let v1 = poly.vertices[i];
                let v2 = poly.vertices[i + 1];
                if (v1 - v0).cross(v2 - v0).length_squared() > 1e-20 {
                    tris.push([v0, v1, v2]);
                }
            }
        }
        tris
    }

    /// Export the solid as an indexed `sex_3d::mesh::Mesh` (triangulated).
    pub fn to_sex3d(&self) -> Mesh {
        let tris = self.to_triangles();
        let mut positions = Vec::with_capacity(tris.len() * 3);
        let mut faces = Vec::with_capacity(tris.len());
        for [a, b, c] in tris {
            let base = positions.len() as u32;
            positions.push(a);
            positions.push(b);
            positions.push(c);
            faces.push(Face::new(vec![base, base + 1, base + 2]));
        }
        Mesh {
            positions,
            faces,
            ..Mesh::default()
        }
    }

    /// Signed volume of this closed solid computed via divergence theorem in `f64`.
    pub fn signed_volume(&self) -> f64 {
        let mut vol6 = 0.0_f64;
        for [a, b, c] in self.to_triangles() {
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

    /// Axis-aligned bounding box of all vertices in this solid.
    pub fn aabb(&self) -> Aabb {
        let mut aabb = Aabb::EMPTY;
        for poly in &self.polygons {
            for &v in &poly.vertices {
                aabb.grow(v);
            }
        }
        aabb
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plane_classification_and_splitting_modes() {
        let plane = CsgPlane::new(Vec3::Z, 0.0);
        let eps = 1e-4;

        // Spanning quad crossing z = 0 from z = -1 to z = +1.
        let quad = CsgPolygon::from_vertices(vec![
            Vec3::new(0.0, 0.0, -1.0),
            Vec3::new(1.0, 0.0, -1.0),
            Vec3::new(1.0, 0.0, 1.0),
            Vec3::new(0.0, 0.0, 1.0),
        ])
        .unwrap();
        assert_eq!(plane.classify_polygon(&quad, eps), PlaneClassification::Spanning);

        let (mut cf, mut cb, mut f, mut b) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        plane.split_polygon(&quad, eps, &mut cf, &mut cb, &mut f, &mut b);
        assert!(cf.is_empty() && cb.is_empty());
        assert_eq!(f.len(), 1);
        assert_eq!(b.len(), 1);
        assert!(f[0].vertices.iter().all(|v| v.z >= -eps));
        assert!(b[0].vertices.iter().all(|v| v.z <= eps));

        // Coplanar polygon within custom epsilon.
        let coplanar_quad = CsgPolygon::from_vertices(vec![
            Vec3::new(0.0, 0.0, 5e-5),
            Vec3::new(1.0, 0.0, 5e-5),
            Vec3::new(1.0, 1.0, 5e-5),
            Vec3::new(0.0, 1.0, 5e-5),
        ])
        .unwrap();
        assert_eq!(
            plane.classify_polygon(&coplanar_quad, 1e-4),
            PlaneClassification::Coplanar
        );
        assert_eq!(
            plane.classify_polygon(&coplanar_quad, 1e-6),
            PlaneClassification::Front
        );
    }

    #[test]
    fn overlapping_boxes_union_subtract_intersect_volume_and_aabb() {
        // Box A: [-1, 1]^3 -> volume = 8.0
        // Box B: [0, 2] x [-1, 1] x [-1, 1] -> volume = 8.0
        // Overlap: [0, 1] x [-1, 1] x [-1, 1] -> volume = 4.0
        let a = CsgSolid::box_solid(Vec3::ZERO, Vec3::ONE);
        let b = CsgSolid::box_solid(Vec3::new(1.0, 0.0, 0.0), Vec3::ONE);

        assert!((a.signed_volume() - 8.0).abs() < 1e-4);
        assert!((b.signed_volume() - 8.0).abs() < 1e-4);

        let u = a.union(&b);
        assert!(
            (u.signed_volume() - 12.0).abs() < 1e-3,
            "union volume expected 12.0, got {}",
            u.signed_volume()
        );
        let u_aabb = u.aabb();
        assert!(u_aabb.min.approx_eq(Vec3::new(-1.0, -1.0, -1.0), 1e-4));
        assert!(u_aabb.max.approx_eq(Vec3::new(2.0, 1.0, 1.0), 1e-4));

        let s = a.subtract(&b);
        assert!(
            (s.signed_volume() - 4.0).abs() < 1e-3,
            "subtract volume expected 4.0, got {}",
            s.signed_volume()
        );
        let s_aabb = s.aabb();
        assert!(s_aabb.min.approx_eq(Vec3::new(-1.0, -1.0, -1.0), 1e-4));
        assert!(s_aabb.max.approx_eq(Vec3::new(0.0, 1.0, 1.0), 1e-4));

        let i = a.intersect(&b);
        assert!(
            (i.signed_volume() - 4.0).abs() < 1e-3,
            "intersect volume expected 4.0, got {}",
            i.signed_volume()
        );
        let i_aabb = i.aabb();
        assert!(i_aabb.min.approx_eq(Vec3::new(0.0, -1.0, -1.0), 1e-4));
        assert!(i_aabb.max.approx_eq(Vec3::new(1.0, 1.0, 1.0), 1e-4));
    }

    #[test]
    fn disjoint_boxes_boolean_ops() {
        let a = CsgSolid::box_solid(Vec3::new(-2.0, 0.0, 0.0), Vec3::splat(0.5)); // vol = 1
        let b = CsgSolid::box_solid(Vec3::new(2.0, 0.0, 0.0), Vec3::splat(0.5)); // vol = 1

        let u = a.union(&b);
        assert!((u.signed_volume() - 2.0).abs() < 1e-3);
        let u_aabb = u.aabb();
        assert!(u_aabb.min.approx_eq(Vec3::new(-2.5, -0.5, -0.5), 1e-4));
        assert!(u_aabb.max.approx_eq(Vec3::new(2.5, 0.5, 0.5), 1e-4));

        let s = a.subtract(&b);
        assert!((s.signed_volume() - 1.0).abs() < 1e-3);
        assert!(s.aabb().min.approx_eq(Vec3::new(-2.5, -0.5, -0.5), 1e-4));
        assert!(s.aabb().max.approx_eq(Vec3::new(-1.5, 0.5, 0.5), 1e-4));

        let i = a.intersect(&b);
        assert!(i.is_empty());
        assert!(i.signed_volume().abs() < 1e-6);
    }

    #[test]
    fn box_minus_cylinder_through_hole_volume() {
        // Box [-1, 1]^3 (vol = 8.0) minus a vertical cylinder of radius 0.5 passing cleanly through.
        let cube = CsgSolid::box_solid(Vec3::ZERO, Vec3::ONE);
        let cyl = CsgSolid::cylinder_solid(
            Vec3::new(0.0, -2.0, 0.0),
            Vec3::new(0.0, 2.0, 0.0),
            0.5,
            24,
        );

        // Regular 24-gon prism of radius 0.5 and height 2.0 (portion inside cube):
        // Exact polygon area = (n/2) * r^2 * sin(2*pi/n)
        let n = 24.0_f64;
        let expected_hole_vol = 2.0 * (0.5 * n * 0.25 * (2.0 * core::f64::consts::PI / n).sin());
        let expected_vol = 8.0 - expected_hole_vol;

        let drilled = cube.subtract(&cyl);
        let vol = drilled.signed_volume();
        assert!(
            (vol - expected_vol).abs() < 0.02,
            "drilled box volume expected {expected_vol:.4}, got {vol:.4}"
        );

        // Outer AABB should remain [-1, 1]^3.
        let aabb = drilled.aabb();
        assert!(aabb.min.approx_eq(Vec3::splat(-1.0), 1e-4));
        assert!(aabb.max.approx_eq(Vec3::splat(1.0), 1e-4));
        assert!(!drilled.to_triangles().is_empty());
    }

    #[test]
    fn box_minus_interior_sphere_and_intersect_sphere() {
        // Box [-1, 1]^3 (vol = 8.0) and a sphere of radius 0.6 completely inside it.
        let cube = CsgSolid::box_solid(Vec3::ZERO, Vec3::ONE);
        let sphere = CsgSolid::sphere_solid(Vec3::ZERO, 0.6, 16, 10);

        let sphere_vol = sphere.signed_volume();
        let analytic_sphere_vol = (4.0 / 3.0) * core::f64::consts::PI * 0.6_f64.powi(3);
        // UV sphere with 16x10 segments is slightly inscribed inside the exact sphere.
        assert!(
            (sphere_vol - analytic_sphere_vol).abs() < 0.05,
            "sphere_vol={sphere_vol}, analytic={analytic_sphere_vol}"
        );

        // Box \ Sphere has volume = 8.0 - sphere_vol.
        let hollowed = cube.subtract(&sphere);
        let hollowed_vol = hollowed.signed_volume();
        assert!(
            (hollowed_vol - (8.0 - sphere_vol)).abs() < 0.02,
            "expected {}, got {}",
            8.0 - sphere_vol,
            hollowed_vol
        );

        // Box ∩ Sphere has volume = sphere_vol.
        let inter = cube.intersect(&sphere);
        let inter_vol = inter.signed_volume();
        assert!(
            (inter_vol - sphere_vol).abs() < 0.02,
            "expected {sphere_vol}, got {inter_vol}"
        );

        // Export to sex-3d Mesh has matching triangle count.
        let mesh = hollowed.to_sex3d();
        assert_eq!(mesh.faces.len(), hollowed.to_triangles().len());
    }
}
