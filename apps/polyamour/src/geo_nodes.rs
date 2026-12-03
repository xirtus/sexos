// SPDX-License-Identifier: GPL-3.0-only
//! Procedural Geometry Nodes DAG evaluator for Polyamour.
//!
//! Pure-Rust, deterministic, zero-dependency procedural 3D modeling graph
//! modeled after Blender Geometry Nodes. Supports:
//! - Primitive generators: [`GeoNodeOp::Grid`], [`GeoNodeOp::UvSphere`]
//! - Deformation & transforms: [`GeoNodeOp::Transform`], [`GeoNodeOp::NoiseDisplace`]
//! - Point scattering & instancing: [`GeoNodeOp::ScatterPointsOnFaces`],
//!   [`GeoNodeOp::InstanceOnPoints`]
//! - Composition & cleanup: [`GeoNodeOp::JoinGeometry`],
//!   [`GeoNodeOp::MergeByDistance`]
//!
//! Evaluation performs topological sorting with cycle detection and caches
//! intermediate outputs so diamond DAGs evaluate each upstream node once.

use std::collections::HashMap;
use std::f32::consts::PI;

/// Index of a node inside a [`GeoNodeGraph`].
pub type NodeId = usize;

// ---------------------------------------------------------------------------
// Internal 3D math & deterministic PRNG / 3D value-noise helpers
// ---------------------------------------------------------------------------

#[inline]
fn v_add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

#[inline]
fn v_sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[inline]
fn v_scale(a: [f32; 3], s: f32) -> [f32; 3] {
    [a[0] * s, a[1] * s, a[2] * s]
}

#[inline]
fn v_mul(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] * b[0], a[1] * b[1], a[2] * b[2]]
}

#[inline]
fn v_dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
fn v_cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[inline]
fn v_len_sq(a: [f32; 3]) -> f32 {
    v_dot(a, a)
}

#[inline]
fn v_len(a: [f32; 3]) -> f32 {
    v_len_sq(a).sqrt()
}

#[inline]
fn v_normalize_or(a: [f32; 3], fallback: [f32; 3]) -> [f32; 3] {
    let l = v_len(a);
    if l > 1e-8 {
        v_scale(a, 1.0 / l)
    } else {
        fallback
    }
}

/// Apply XYZ intrinsic Euler rotation (`rot = [rx, ry, rz]` radians) to vector `p`.
#[inline]
fn rotate_euler_xyz(p: [f32; 3], rot: [f32; 3]) -> [f32; 3] {
    let (sx, cx) = rot[0].sin_cos();
    let (sy, cy) = rot[1].sin_cos();
    let (sz, cz) = rot[2].sin_cos();

    // Rotate X
    let x1 = p[0];
    let y1 = p[1] * cx - p[2] * sx;
    let z1 = p[1] * sx + p[2] * cx;

    // Rotate Y
    let x2 = x1 * cy + z1 * sy;
    let y2 = y1;
    let z2 = -x1 * sy + z1 * cy;

    // Rotate Z
    [x2 * cz - y2 * sz, x2 * sz + y2 * cz, z2]
}

/// Apply SRT transform: scale -> Euler XYZ rotation -> translation.
#[inline]
fn transform_point(
    p: [f32; 3],
    translation: [f32; 3],
    rotation: [f32; 3],
    scale: [f32; 3],
) -> [f32; 3] {
    let scaled = v_mul(p, scale);
    let rotated = rotate_euler_xyz(scaled, rotation);
    v_add(rotated, translation)
}

/// Compute Euler XYZ rotation that aligns `+Z` (`[0, 0, 1]`) with unit normal `n`.
fn euler_align_z_to_normal(n: [f32; 3]) -> [f32; 3] {
    let n = v_normalize_or(n, [0.0, 0.0, 1.0]);
    // For Rz * Ry * Rx applied to [0, 0, 1]:
    // Rx(rx) * [0, 0, 1] = [0, -sin(rx), cos(rx)]
    // Ry(ry) * [0, -sin(rx), cos(rx)] = [cos(rx)*sin(ry), -sin(rx), cos(rx)*cos(ry)]
    // Setting rz = 0:
    //   -sin(rx) = n.y  =>  rx = -asin(n.y.clamp(-1, 1))
    //   ry = atan2(n.x, n.z)
    let rx = -n[1].clamp(-1.0, 1.0).asin();
    let ry = n[0].atan2(n[2]);
    [rx, ry, 0.0]
}

/// Deterministic SplitMix64 PRNG.
struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    #[inline]
    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform float in `[0.0, 1.0)`.
    #[inline]
    fn next_f32(&mut self) -> f32 {
        ((self.next_u64() >> 40) as f32) * (1.0 / ((1u32 << 24) as f32))
    }
}

/// Deterministic hash of 3D integer lattice coordinate + seed into `[-1.0, 1.0]`.
#[inline]
fn hash_lattice_3d(x: i32, y: i32, z: i32, seed: u64) -> f32 {
    let mut h = seed
        ^ (x as i64 as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ (y as i64 as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9)
        ^ (z as i64 as u64).wrapping_mul(0x94D0_49BB_1331_11EB);
    h = (h ^ (h >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    h = (h ^ (h >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    h ^= h >> 31;
    let u01 = ((h >> 40) as f32) * (1.0 / ((1u32 << 24) as f32));
    u01 * 2.0 - 1.0
}

#[inline]
fn quintic(t: f32) -> f32 {
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

#[inline]
fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// Smooth deterministic 3D value noise in `[-1.0, 1.0]`.
fn value_noise_3d(p: [f32; 3], seed: u64) -> f32 {
    let ix = p[0].floor() as i32;
    let iy = p[1].floor() as i32;
    let iz = p[2].floor() as i32;

    let fx = quintic(p[0] - ix as f32);
    let fy = quintic(p[1] - iy as f32);
    let fz = quintic(p[2] - iz as f32);

    let c000 = hash_lattice_3d(ix, iy, iz, seed);
    let c100 = hash_lattice_3d(ix + 1, iy, iz, seed);
    let c010 = hash_lattice_3d(ix, iy + 1, iz, seed);
    let c110 = hash_lattice_3d(ix + 1, iy + 1, iz, seed);
    let c001 = hash_lattice_3d(ix, iy, iz + 1, seed);
    let c101 = hash_lattice_3d(ix + 1, iy, iz + 1, seed);
    let c011 = hash_lattice_3d(ix, iy + 1, iz + 1, seed);
    let c111 = hash_lattice_3d(ix + 1, iy + 1, iz + 1, seed);

    let x00 = lerp(c000, c100, fx);
    let x10 = lerp(c010, c110, fx);
    let x01 = lerp(c001, c101, fx);
    let x11 = lerp(c011, c111, fx);

    let y0 = lerp(x00, x10, fy);
    let y1 = lerp(x01, x11, fy);

    lerp(y0, y1, fz)
}

/// Deterministic 3D fractional Brownian motion (fBM) noise in `[-1.0, 1.0]`.
fn fbm_3d(p: [f32; 3], frequency: f32, octaves: u32, seed: u64) -> f32 {
    let oct = octaves.max(1);
    let mut sum = 0.0f32;
    let mut amp = 1.0f32;
    let mut amp_sum = 0.0f32;
    let mut freq = frequency;
    for o in 0..oct {
        let sp = v_scale(p, freq);
        let oct_seed = seed.wrapping_add((o as u64).wrapping_mul(0x517C_C1B7_2722_0A95));
        sum += value_noise_3d(sp, oct_seed) * amp;
        amp_sum += amp;
        freq *= 2.0;
        amp *= 0.5;
    }
    if amp_sum > 0.0 { sum / amp_sum } else { 0.0 }
}

// ---------------------------------------------------------------------------
// Core Geometry Data Types
// ---------------------------------------------------------------------------

/// Indexed 3D triangle mesh produced or consumed by Geometry Nodes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GeoMesh {
    pub verts: Vec<[f32; 3]>,
    pub tris: Vec<[u32; 3]>,
}

impl GeoMesh {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn from_tri_mesh(verts: Vec<[f32; 3]>, tris: Vec<[u32; 3]>) -> Self {
        Self { verts, tris }
    }

    pub fn to_tri_mesh(&self) -> (Vec<[f32; 3]>, Vec<[u32; 3]>) {
        (self.verts.clone(), self.tris.clone())
    }

    pub fn is_empty(&self) -> bool {
        self.verts.is_empty()
    }

    pub fn vertex_count(&self) -> usize {
        self.verts.len()
    }

    pub fn triangle_count(&self) -> usize {
        self.tris.len()
    }

    /// Axis-aligned bounding box `(min, max)` of all vertices.
    pub fn bounds(&self) -> Option<([f32; 3], [f32; 3])> {
        let first = *self.verts.first()?;
        let mut min = first;
        let mut max = first;
        for &v in &self.verts[1..] {
            for ax in 0..3 {
                if v[ax] < min[ax] {
                    min[ax] = v[ax];
                }
                if v[ax] > max[ax] {
                    max[ax] = v[ax];
                }
            }
        }
        Some((min, max))
    }

    /// Compute area-weighted smooth vertex normals.
    pub fn compute_vertex_normals(&self) -> Vec<[f32; 3]> {
        let mut normals = vec![[0.0f32; 3]; self.verts.len()];
        for &[a, b, c] in &self.tris {
            let (ia, ib, ic) = (a as usize, b as usize, c as usize);
            if ia >= self.verts.len() || ib >= self.verts.len() || ic >= self.verts.len() {
                continue;
            }
            let face_n = v_cross(
                v_sub(self.verts[ib], self.verts[ia]),
                v_sub(self.verts[ic], self.verts[ia]),
            );
            normals[ia] = v_add(normals[ia], face_n);
            normals[ib] = v_add(normals[ib], face_n);
            normals[ic] = v_add(normals[ic], face_n);
        }
        for n in &mut normals {
            *n = v_normalize_or(*n, [0.0, 0.0, 1.0]);
        }
        normals
    }
}

/// A single scattered point sample with surface orientation and scale.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PointSample {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    /// Euler XYZ rotation in radians.
    pub rotation: [f32; 3],
    pub scale: [f32; 3],
}

/// Collection of scattered points passed between Geometry Nodes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PointCloud {
    pub points: Vec<PointSample>,
}

/// Runtime value flowing along Geometry Node sockets.
#[derive(Clone, Debug, PartialEq)]
pub enum GeoData {
    Mesh(GeoMesh),
    Points(PointCloud),
    Empty,
}

impl GeoData {
    pub fn kind_name(&self) -> &'static str {
        match self {
            GeoData::Mesh(_) => "Mesh",
            GeoData::Points(_) => "Points",
            GeoData::Empty => "Empty",
        }
    }

    pub fn as_mesh(&self) -> Option<&GeoMesh> {
        match self {
            GeoData::Mesh(m) => Some(m),
            _ => None,
        }
    }

    pub fn into_mesh(self) -> Option<GeoMesh> {
        match self {
            GeoData::Mesh(m) => Some(m),
            _ => None,
        }
    }

    pub fn as_points(&self) -> Option<&PointCloud> {
        match self {
            GeoData::Points(p) => Some(p),
            _ => None,
        }
    }
}

// ---------------------------------------------------------------------------
// Geometry Node Operations & Errors
// ---------------------------------------------------------------------------

/// Procedural Geometry Node operations.
#[derive(Clone, Debug, PartialEq)]
pub enum GeoNodeOp {
    /// Generate a subdivided rectangular grid on the XY plane centered at origin (`+Z` normal).
    Grid {
        size_x: f32,
        size_y: f32,
        verts_x: u32,
        verts_y: u32,
    },
    /// Generate a UV sphere centered at origin with poles along `+Z` / `-Z`.
    UvSphere {
        radius: f32,
        segments: u32,
        rings: u32,
    },
    /// Apply SRT transform (scale -> Euler XYZ rotation -> translation) to a mesh or point cloud.
    Transform {
        input: NodeId,
        translation: [f32; 3],
        rotation: [f32; 3],
        scale: [f32; 3],
    },
    /// Deterministically displace mesh vertices with 3D fBM value noise.
    NoiseDisplace {
        input: NodeId,
        frequency: f32,
        amplitude: f32,
        octaves: u32,
        seed: u64,
        /// If `true`, displaces along smooth vertex normal; otherwise 3-axis vector noise.
        along_normal: bool,
    },
    /// Area-weighted deterministic point scatter across the triangles of a mesh.
    ScatterPointsOnFaces {
        input: NodeId,
        count: usize,
        seed: u64,
        align_to_normal: bool,
    },
    /// Stamp copies of an instance mesh onto every point of a point cloud.
    InstanceOnPoints {
        points: NodeId,
        instance: NodeId,
        scale: [f32; 3],
    },
    /// Join multiple meshes (or multiple point clouds) into one geometry.
    JoinGeometry {
        inputs: Vec<NodeId>,
    },
    /// Weld vertices within Euclidean distance `<= threshold` and drop degenerate triangles.
    MergeByDistance {
        input: NodeId,
        threshold: f32,
    },
}

/// Errors returned by [`GeoNodeGraph`] evaluation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GeoEvalError {
    EmptyGraph,
    InvalidNodeId(NodeId),
    CycleDetected(NodeId),
    TypeMismatch {
        node: NodeId,
        expected: &'static str,
        found: &'static str,
    },
}

// ---------------------------------------------------------------------------
// Primitive & Operator Implementations
// ---------------------------------------------------------------------------

/// Build a subdivided grid on the XY plane centered at origin.
pub fn eval_grid(size_x: f32, size_y: f32, verts_x: u32, verts_y: u32) -> GeoMesh {
    let vx = verts_x.max(2) as usize;
    let vy = verts_y.max(2) as usize;
    let half_x = size_x * 0.5;
    let half_y = size_y * 0.5;

    let mut verts = Vec::with_capacity(vx * vy);
    for iy in 0..vy {
        let ty = iy as f32 / (vy - 1) as f32;
        let y = -half_y + ty * size_y;
        for ix in 0..vx {
            let tx = ix as f32 / (vx - 1) as f32;
            let x = -half_x + tx * size_x;
            verts.push([x, y, 0.0]);
        }
    }

    let mut tris = Vec::with_capacity((vx - 1) * (vy - 1) * 2);
    for iy in 0..(vy - 1) {
        for ix in 0..(vx - 1) {
            let a = (iy * vx + ix) as u32;
            let b = (iy * vx + ix + 1) as u32;
            let c = ((iy + 1) * vx + ix + 1) as u32;
            let d = ((iy + 1) * vx + ix) as u32;
            tris.push([a, b, c]);
            tris.push([a, c, d]);
        }
    }

    GeoMesh { verts, tris }
}

/// Build a watertight UV sphere centered at origin with poles at `+Z` and `-Z`.
pub fn eval_uv_sphere(radius: f32, segments: u32, rings: u32) -> GeoMesh {
    let segs = segments.max(3) as usize;
    let rngs = rings.max(2) as usize;
    let r = radius.abs();

    let mut verts = Vec::with_capacity(2 + (rngs - 1) * segs);
    // Index 0: north pole (+Z)
    verts.push([0.0, 0.0, r]);

    // Intermediate latitude rings (1 .. rngs-1)
    for ring in 1..rngs {
        let phi = PI * (ring as f32 / rngs as f32);
        let sin_phi = phi.sin();
        let cos_phi = phi.cos();
        for seg in 0..segs {
            let theta = 2.0 * PI * (seg as f32 / segs as f32);
            let (sin_t, cos_t) = theta.sin_cos();
            verts.push([r * sin_phi * cos_t, r * sin_phi * sin_t, r * cos_phi]);
        }
    }

    // Last index: south pole (-Z)
    let south_pole = verts.len() as u32;
    verts.push([0.0, 0.0, -r]);

    let mut tris = Vec::with_capacity(segs * 2 + (rngs - 2) * segs * 2);

    // North cap fan (CCW outward)
    for seg in 0..segs {
        let next = (seg + 1) % segs;
        let a = (1 + seg) as u32;
        let b = (1 + next) as u32;
        tris.push([0, a, b]);
    }

    // Middle quad strips
    for ring in 0..(rngs - 2) {
        let row0 = 1 + ring * segs;
        let row1 = 1 + (ring + 1) * segs;
        for seg in 0..segs {
            let next = (seg + 1) % segs;
            let a = (row0 + seg) as u32;
            let b = (row0 + next) as u32;
            let c = (row1 + next) as u32;
            let d = (row1 + seg) as u32;
            tris.push([a, d, c]);
            tris.push([a, c, b]);
        }
    }

    // South cap fan (CCW outward)
    let last_row = 1 + (rngs - 2) * segs;
    for seg in 0..segs {
        let next = (seg + 1) % segs;
        let a = (last_row + seg) as u32;
        let b = (last_row + next) as u32;
        tris.push([south_pole, b, a]);
    }

    GeoMesh { verts, tris }
}

/// Apply SRT transform to a mesh (flips winding if scale determinant is negative).
pub fn eval_transform_mesh(
    mesh: &GeoMesh,
    translation: [f32; 3],
    rotation: [f32; 3],
    scale: [f32; 3],
) -> GeoMesh {
    let verts = mesh
        .verts
        .iter()
        .map(|&p| transform_point(p, translation, rotation, scale))
        .collect();
    let flip = (scale[0] * scale[1] * scale[2]) < 0.0;
    let tris = if flip {
        mesh.tris.iter().map(|&[a, b, c]| [a, c, b]).collect()
    } else {
        mesh.tris.clone()
    };
    GeoMesh { verts, tris }
}

/// Apply SRT transform to a point cloud.
pub fn eval_transform_points(
    cloud: &PointCloud,
    translation: [f32; 3],
    rotation: [f32; 3],
    scale: [f32; 3],
) -> PointCloud {
    let points = cloud
        .points
        .iter()
        .map(|pt| PointSample {
            position: transform_point(pt.position, translation, rotation, scale),
            normal: v_normalize_or(rotate_euler_xyz(pt.normal, rotation), [0.0, 0.0, 1.0]),
            rotation: v_add(pt.rotation, rotation),
            scale: v_mul(pt.scale, scale),
        })
        .collect();
    PointCloud { points }
}

/// Deterministically displace mesh vertices via 3D fBM noise.
pub fn eval_noise_displace(
    mesh: &GeoMesh,
    frequency: f32,
    amplitude: f32,
    octaves: u32,
    seed: u64,
    along_normal: bool,
) -> GeoMesh {
    let normals = if along_normal {
        mesh.compute_vertex_normals()
    } else {
        Vec::new()
    };

    let mut verts = Vec::with_capacity(mesh.verts.len());
    for (i, &p) in mesh.verts.iter().enumerate() {
        if along_normal {
            let n_val = fbm_3d(p, frequency, octaves, seed) * amplitude;
            verts.push(v_add(p, v_scale(normals[i], n_val)));
        } else {
            let dx = fbm_3d(p, frequency, octaves, seed) * amplitude;
            let dy = fbm_3d(
                p,
                frequency,
                octaves,
                seed.wrapping_add(0xD1B5_4A32_D192_ED03),
            ) * amplitude;
            let dz = fbm_3d(
                p,
                frequency,
                octaves,
                seed.wrapping_add(0x94D0_49BB_1331_11EB),
            ) * amplitude;
            verts.push(v_add(p, [dx, dy, dz]));
        }
    }

    GeoMesh {
        verts,
        tris: mesh.tris.clone(),
    }
}

/// Area-weighted deterministic point scatter across mesh triangles.
pub fn eval_scatter_points(
    mesh: &GeoMesh,
    count: usize,
    seed: u64,
    align_to_normal: bool,
) -> PointCloud {
    if count == 0 || mesh.tris.is_empty() || mesh.verts.is_empty() {
        return PointCloud::default();
    }

    let mut cdf = Vec::with_capacity(mesh.tris.len());
    let mut face_normals = Vec::with_capacity(mesh.tris.len());
    let mut total_area = 0.0f32;

    for &[a, b, c] in &mesh.tris {
        let (ia, ib, ic) = (a as usize, b as usize, c as usize);
        if ia >= mesh.verts.len() || ib >= mesh.verts.len() || ic >= mesh.verts.len() {
            cdf.push(total_area);
            face_normals.push([0.0, 0.0, 1.0]);
            continue;
        }
        let cross = v_cross(
            v_sub(mesh.verts[ib], mesh.verts[ia]),
            v_sub(mesh.verts[ic], mesh.verts[ia]),
        );
        let double_area = v_len(cross);
        total_area += 0.5 * double_area;
        cdf.push(total_area);
        face_normals.push(if double_area > 1e-8 {
            v_scale(cross, 1.0 / double_area)
        } else {
            [0.0, 0.0, 1.0]
        });
    }

    if total_area <= 1e-12 {
        return PointCloud::default();
    }

    let mut rng = SplitMix64::new(seed);
    let mut points = Vec::with_capacity(count);

    for _ in 0..count {
        let target = rng.next_f32() * total_area;
        let tri_idx = match cdf.binary_search_by(|a| {
            a.partial_cmp(&target).unwrap_or(std::cmp::Ordering::Less)
        }) {
            Ok(i) => i.min(mesh.tris.len() - 1),
            Err(i) => i.min(mesh.tris.len() - 1),
        };

        let [ia, ib, ic] = mesh.tris[tri_idx];
        let pa = mesh.verts[ia as usize];
        let pb = mesh.verts[ib as usize];
        let pc = mesh.verts[ic as usize];

        // Uniform barycentric sampling over triangle
        let sqrt_r1 = rng.next_f32().sqrt();
        let r2 = rng.next_f32();
        let u = 1.0 - sqrt_r1;
        let v = sqrt_r1 * (1.0 - r2);
        let w = sqrt_r1 * r2;

        let position = [
            u * pa[0] + v * pb[0] + w * pc[0],
            u * pa[1] + v * pb[1] + w * pc[1],
            u * pa[2] + v * pb[2] + w * pc[2],
        ];
        let normal = face_normals[tri_idx];
        let rotation = if align_to_normal {
            euler_align_z_to_normal(normal)
        } else {
            [0.0; 3]
        };

        points.push(PointSample {
            position,
            normal,
            rotation,
            scale: [1.0, 1.0, 1.0],
        });
    }

    PointCloud { points }
}

/// Stamp transformed copies of `instance` onto every point in `cloud`.
pub fn eval_instance_on_points(
    cloud: &PointCloud,
    instance: &GeoMesh,
    scale: [f32; 3],
) -> GeoMesh {
    if cloud.points.is_empty() || instance.verts.is_empty() {
        return GeoMesh::new();
    }

    let mut verts = Vec::with_capacity(cloud.points.len() * instance.verts.len());
    let mut tris = Vec::with_capacity(cloud.points.len() * instance.tris.len());

    for pt in &cloud.points {
        let base = verts.len() as u32;
        let eff_scale = v_mul(pt.scale, scale);
        let flip = (eff_scale[0] * eff_scale[1] * eff_scale[2]) < 0.0;

        for &v in &instance.verts {
            verts.push(transform_point(v, pt.position, pt.rotation, eff_scale));
        }
        for &[a, b, c] in &instance.tris {
            if flip {
                tris.push([base + a, base + c, base + b]);
            } else {
                tris.push([base + a, base + b, base + c]);
            }
        }
    }

    GeoMesh { verts, tris }
}

/// Join multiple meshes into a single combined mesh.
pub fn eval_join_meshes(meshes: &[&GeoMesh]) -> GeoMesh {
    let total_v: usize = meshes.iter().map(|m| m.verts.len()).sum();
    let total_t: usize = meshes.iter().map(|m| m.tris.len()).sum();
    let mut verts = Vec::with_capacity(total_v);
    let mut tris = Vec::with_capacity(total_t);

    for m in meshes {
        let base = verts.len() as u32;
        verts.extend_from_slice(&m.verts);
        for &[a, b, c] in &m.tris {
            tris.push([base + a, base + b, base + c]);
        }
    }

    GeoMesh { verts, tris }
}

/// Weld vertices within Euclidean distance `<= threshold` using a 3D spatial hash
/// grid, remapping triangles and dropping degenerate faces.
pub fn eval_merge_by_distance(mesh: &GeoMesh, threshold: f32) -> GeoMesh {
    if mesh.verts.is_empty() {
        return GeoMesh::new();
    }
    if threshold <= 0.0 {
        return mesh.clone();
    }

    let cell_size = threshold.max(1e-7);
    let inv_cell = 1.0 / cell_size;
    let thresh_sq = threshold * threshold;

    let mut grid: HashMap<(i32, i32, i32), Vec<u32>> = HashMap::new();
    let mut out_verts: Vec<[f32; 3]> = Vec::with_capacity(mesh.verts.len());
    let mut remap: Vec<u32> = Vec::with_capacity(mesh.verts.len());

    for &v in &mesh.verts {
        let cx = (v[0] * inv_cell).floor() as i32;
        let cy = (v[1] * inv_cell).floor() as i32;
        let cz = (v[2] * inv_cell).floor() as i32;

        let mut found: Option<u32> = None;
        'search: for dx in -1..=1 {
            for dy in -1..=1 {
                for dz in -1..=1 {
                    if let Some(bucket) = grid.get(&(cx + dx, cy + dy, cz + dz)) {
                        for &cand in bucket {
                            if v_len_sq(v_sub(v, out_verts[cand as usize])) <= thresh_sq {
                                found = Some(cand);
                                break 'search;
                            }
                        }
                    }
                }
            }
        }

        if let Some(existing) = found {
            remap.push(existing);
        } else {
            let idx = out_verts.len() as u32;
            out_verts.push(v);
            grid.entry((cx, cy, cz)).or_default().push(idx);
            remap.push(idx);
        }
    }

    let mut out_tris = Vec::with_capacity(mesh.tris.len());
    for &[a, b, c] in &mesh.tris {
        let (ia, ib, ic) = (a as usize, b as usize, c as usize);
        if ia >= remap.len() || ib >= remap.len() || ic >= remap.len() {
            continue;
        }
        let na = remap[ia];
        let nb = remap[ib];
        let nc = remap[ic];
        if na == nb || nb == nc || nc == na {
            continue;
        }
        out_tris.push([na, nb, nc]);
    }

    GeoMesh {
        verts: out_verts,
        tris: out_tris,
    }
}

// ---------------------------------------------------------------------------
// DAG Node Graph & Evaluator
// ---------------------------------------------------------------------------

/// Directed Acyclic Graph of procedural Geometry Nodes.
#[derive(Clone, Debug, Default)]
pub struct GeoNodeGraph {
    nodes: Vec<GeoNodeOp>,
    output: Option<NodeId>,
}

impl GeoNodeGraph {
    pub fn new() -> Self {
        Self::default()
    }

    /// Append a node to the graph and return its [`NodeId`].
    pub fn add_node(&mut self, op: GeoNodeOp) -> NodeId {
        let id = self.nodes.len();
        self.nodes.push(op);
        id
    }

    /// Replace an existing node's operation (useful for live parameter editing or cycle tests).
    pub fn set_node(&mut self, id: NodeId, op: GeoNodeOp) -> Result<(), GeoEvalError> {
        let slot = self
            .nodes
            .get_mut(id)
            .ok_or(GeoEvalError::InvalidNodeId(id))?;
        *slot = op;
        Ok(())
    }

    /// Set the active output node evaluated by [`evaluate`](Self::evaluate).
    pub fn set_output(&mut self, id: NodeId) {
        self.output = Some(id);
    }

    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    pub fn output(&self) -> Option<NodeId> {
        self.output
    }

    /// Compute a topological evaluation order for all ancestors of `root` (including `root`).
    ///
    /// Returns [`GeoEvalError::CycleDetected`] if a cycle is encountered or
    /// [`GeoEvalError::InvalidNodeId`] if any referenced node index is out of bounds.
    pub fn topological_order(&self, root: NodeId) -> Result<Vec<NodeId>, GeoEvalError> {
        if root >= self.nodes.len() {
            return Err(GeoEvalError::InvalidNodeId(root));
        }

        // 0 = unvisited, 1 = visiting (on stack), 2 = visited
        let mut state = vec![0u8; self.nodes.len()];
        let mut order = Vec::new();
        self.dfs_topo(root, &mut state, &mut order)?;
        Ok(order)
    }

    fn dfs_topo(
        &self,
        id: NodeId,
        state: &mut [u8],
        order: &mut Vec<NodeId>,
    ) -> Result<(), GeoEvalError> {
        if id >= self.nodes.len() {
            return Err(GeoEvalError::InvalidNodeId(id));
        }
        match state[id] {
            1 => return Err(GeoEvalError::CycleDetected(id)),
            2 => return Ok(()),
            _ => {}
        }
        state[id] = 1;

        match &self.nodes[id] {
            GeoNodeOp::Grid { .. } | GeoNodeOp::UvSphere { .. } => {}
            GeoNodeOp::Transform { input, .. }
            | GeoNodeOp::NoiseDisplace { input, .. }
            | GeoNodeOp::ScatterPointsOnFaces { input, .. }
            | GeoNodeOp::MergeByDistance { input, .. } => {
                self.dfs_topo(*input, state, order)?;
            }
            GeoNodeOp::InstanceOnPoints {
                points, instance, ..
            } => {
                self.dfs_topo(*points, state, order)?;
                self.dfs_topo(*instance, state, order)?;
            }
            GeoNodeOp::JoinGeometry { inputs } => {
                for &inp in inputs {
                    self.dfs_topo(inp, state, order)?;
                }
            }
        }

        state[id] = 2;
        order.push(id);
        Ok(())
    }

    /// Evaluate the graph's configured output node.
    pub fn evaluate(&self) -> Result<GeoData, GeoEvalError> {
        let root = self.output.ok_or(GeoEvalError::EmptyGraph)?;
        self.evaluate_node(root)
    }

    /// Evaluate the graph's configured output node and unwrap a [`GeoMesh`].
    pub fn evaluate_mesh(&self) -> Result<GeoMesh, GeoEvalError> {
        let root = self.output.ok_or(GeoEvalError::EmptyGraph)?;
        match self.evaluate_node(root)? {
            GeoData::Mesh(m) => Ok(m),
            other => Err(GeoEvalError::TypeMismatch {
                node: root,
                expected: "Mesh",
                found: other.kind_name(),
            }),
        }
    }

    /// Evaluate any target node in the graph, caching shared upstream dependencies.
    pub fn evaluate_node(&self, root: NodeId) -> Result<GeoData, GeoEvalError> {
        let order = self.topological_order(root)?;
        let mut cache: HashMap<NodeId, GeoData> = HashMap::with_capacity(order.len());

        for id in order {
            let result = match &self.nodes[id] {
                GeoNodeOp::Grid {
                    size_x,
                    size_y,
                    verts_x,
                    verts_y,
                } => GeoData::Mesh(eval_grid(*size_x, *size_y, *verts_x, *verts_y)),

                GeoNodeOp::UvSphere {
                    radius,
                    segments,
                    rings,
                } => GeoData::Mesh(eval_uv_sphere(*radius, *segments, *rings)),

                GeoNodeOp::Transform {
                    input,
                    translation,
                    rotation,
                    scale,
                } => match cache.get(input) {
                    Some(GeoData::Mesh(m)) => {
                        GeoData::Mesh(eval_transform_mesh(m, *translation, *rotation, *scale))
                    }
                    Some(GeoData::Points(p)) => {
                        GeoData::Points(eval_transform_points(p, *translation, *rotation, *scale))
                    }
                    Some(GeoData::Empty) => GeoData::Empty,
                    None => return Err(GeoEvalError::InvalidNodeId(*input)),
                },

                GeoNodeOp::NoiseDisplace {
                    input,
                    frequency,
                    amplitude,
                    octaves,
                    seed,
                    along_normal,
                } => {
                    let mesh = expect_mesh(cache.get(input), *input)?;
                    GeoData::Mesh(eval_noise_displace(
                        mesh,
                        *frequency,
                        *amplitude,
                        *octaves,
                        *seed,
                        *along_normal,
                    ))
                }

                GeoNodeOp::ScatterPointsOnFaces {
                    input,
                    count,
                    seed,
                    align_to_normal,
                } => {
                    let mesh = expect_mesh(cache.get(input), *input)?;
                    GeoData::Points(eval_scatter_points(mesh, *count, *seed, *align_to_normal))
                }

                GeoNodeOp::InstanceOnPoints {
                    points,
                    instance,
                    scale,
                } => {
                    let cloud = expect_points(cache.get(points), *points)?;
                    let inst_mesh = expect_mesh(cache.get(instance), *instance)?;
                    GeoData::Mesh(eval_instance_on_points(cloud, inst_mesh, *scale))
                }

                GeoNodeOp::JoinGeometry { inputs } => {
                    let mut meshes: Vec<&GeoMesh> = Vec::new();
                    let mut clouds: Vec<&PointCloud> = Vec::new();
                    for &inp in inputs {
                        match cache.get(&inp) {
                            Some(GeoData::Mesh(m)) => meshes.push(m),
                            Some(GeoData::Points(p)) => clouds.push(p),
                            Some(GeoData::Empty) => {}
                            None => return Err(GeoEvalError::InvalidNodeId(inp)),
                        }
                    }
                    if !meshes.is_empty() {
                        GeoData::Mesh(eval_join_meshes(&meshes))
                    } else if !clouds.is_empty() {
                        let mut pts = Vec::new();
                        for c in clouds {
                            pts.extend_from_slice(&c.points);
                        }
                        GeoData::Points(PointCloud { points: pts })
                    } else {
                        GeoData::Empty
                    }
                }

                GeoNodeOp::MergeByDistance { input, threshold } => {
                    let mesh = expect_mesh(cache.get(input), *input)?;
                    GeoData::Mesh(eval_merge_by_distance(mesh, *threshold))
                }
            };
            cache.insert(id, result);
        }

        cache
            .remove(&root)
            .ok_or(GeoEvalError::InvalidNodeId(root))
    }
}

fn expect_mesh<'a>(
    data: Option<&'a GeoData>,
    node: NodeId,
) -> Result<&'a GeoMesh, GeoEvalError> {
    match data {
        Some(GeoData::Mesh(m)) => Ok(m),
        Some(other) => Err(GeoEvalError::TypeMismatch {
            node,
            expected: "Mesh",
            found: other.kind_name(),
        }),
        None => Err(GeoEvalError::InvalidNodeId(node)),
    }
}

fn expect_points<'a>(
    data: Option<&'a GeoData>,
    node: NodeId,
) -> Result<&'a PointCloud, GeoEvalError> {
    match data {
        Some(GeoData::Points(p)) => Ok(p),
        Some(other) => Err(GeoEvalError::TypeMismatch {
            node,
            expected: "Points",
            found: other.kind_name(),
        }),
        None => Err(GeoEvalError::InvalidNodeId(node)),
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_and_uv_sphere_topology_and_bounds() {
        let grid = eval_grid(4.0, 2.0, 5, 3);
        assert_eq!(grid.vertex_count(), 15);
        assert_eq!(grid.triangle_count(), 4 * 2 * 2);
        let (min, max) = grid.bounds().unwrap();
        assert!((min[0] - (-2.0)).abs() < 1e-6);
        assert!((max[0] - 2.0).abs() < 1e-6);
        assert!((min[1] - (-1.0)).abs() < 1e-6);
        assert!((max[1] - 1.0).abs() < 1e-6);
        assert!(min[2].abs() < 1e-6 && max[2].abs() < 1e-6);

        let sphere = eval_uv_sphere(2.0, 12, 8);
        assert_eq!(sphere.vertex_count(), 2 + 7 * 12);
        assert_eq!(sphere.triangle_count(), 12 * 2 + 6 * 12 * 2);
        for &v in &sphere.verts {
            let r = v_len(v);
            assert!((r - 2.0).abs() < 1e-5, "vertex not on sphere: r={r}");
        }
    }

    #[test]
    fn transform_flips_winding_on_negative_scale() {
        let grid = eval_grid(2.0, 2.0, 2, 2);
        let normal_t = eval_transform_mesh(&grid, [1.0, 2.0, 3.0], [0.0; 3], [1.0, 1.0, 1.0]);
        assert_eq!(normal_t.tris, grid.tris);
        let (min, max) = normal_t.bounds().unwrap();
        assert!((min[0] - 0.0).abs() < 1e-6 && (max[0] - 2.0).abs() < 1e-6);
        assert!((min[2] - 3.0).abs() < 1e-6 && (max[2] - 3.0).abs() < 1e-6);

        let mirrored = eval_transform_mesh(&grid, [0.0; 3], [0.0; 3], [-1.0, 1.0, 1.0]);
        // Winding must be reversed on each triangle
        for (orig, mir) in grid.tris.iter().zip(mirrored.tris.iter()) {
            assert_eq!(*mir, [orig[0], orig[2], orig[1]]);
        }
    }

    #[test]
    fn noise_displace_is_deterministic_and_displaces_along_normal() {
        let grid = eval_grid(4.0, 4.0, 9, 9);
        let a = eval_noise_displace(&grid, 0.75, 0.5, 3, 42, true);
        let b = eval_noise_displace(&grid, 0.75, 0.5, 3, 42, true);
        assert_eq!(a, b, "noise displace must be bit-identical across runs");

        // Along-normal displacement on XY grid should only move Z
        let mut max_z = 0.0f32;
        for (orig, disp) in grid.verts.iter().zip(a.verts.iter()) {
            assert!((orig[0] - disp[0]).abs() < 1e-6);
            assert!((orig[1] - disp[1]).abs() < 1e-6);
            max_z = max_z.max(disp[2].abs());
        }
        assert!(max_z > 0.01 && max_z <= 0.5 + 1e-5, "max_z={max_z}");
    }

    #[test]
    fn scatter_and_instance_on_points_full_procedural_dag() {
        let mut graph = GeoNodeGraph::new();

        // Terrain: 10x10 Grid -> NoiseDisplace
        let grid = graph.add_node(GeoNodeOp::Grid {
            size_x: 10.0,
            size_y: 10.0,
            verts_x: 11,
            verts_y: 11,
        });
        let terrain = graph.add_node(GeoNodeOp::NoiseDisplace {
            input: grid,
            frequency: 0.4,
            amplitude: 1.0,
            octaves: 3,
            seed: 1337,
            along_normal: true,
        });

        // Scatter 25 points on terrain faces
        let scattered = graph.add_node(GeoNodeOp::ScatterPointsOnFaces {
            input: terrain,
            count: 25,
            seed: 99,
            align_to_normal: true,
        });

        // Rock prototype: small UV sphere
        let rock = graph.add_node(GeoNodeOp::UvSphere {
            radius: 0.2,
            segments: 6,
            rings: 4,
        });

        // Instance rocks on scattered points
        let rocks = graph.add_node(GeoNodeOp::InstanceOnPoints {
            points: scattered,
            instance: rock,
            scale: [1.0, 1.0, 1.0],
        });

        // Join terrain + instanced rocks (diamond DAG sharing `terrain`)
        let joined = graph.add_node(GeoNodeOp::JoinGeometry {
            inputs: vec![terrain, rocks],
        });
        graph.set_output(joined);

        let out1 = graph.evaluate_mesh().expect("DAG evaluation should succeed");
        let out2 = graph.evaluate_mesh().expect("repeat evaluation should succeed");
        assert_eq!(out1, out2, "procedural DAG must be deterministic");

        let terrain_mesh = graph.evaluate_node(terrain).unwrap().into_mesh().unwrap();
        let rock_mesh = graph.evaluate_node(rock).unwrap().into_mesh().unwrap();
        assert_eq!(
            out1.vertex_count(),
            terrain_mesh.vertex_count() + 25 * rock_mesh.vertex_count()
        );
        assert_eq!(
            out1.triangle_count(),
            terrain_mesh.triangle_count() + 25 * rock_mesh.triangle_count()
        );
    }

    #[test]
    fn merge_by_distance_welds_duplicate_seam_vertices() {
        let mut graph = GeoNodeGraph::new();
        // Two 2x2 grids placed side-by-side sharing the x=0 edge
        let left_raw = graph.add_node(GeoNodeOp::Grid {
            size_x: 2.0,
            size_y: 2.0,
            verts_x: 2,
            verts_y: 2,
        });
        let left = graph.add_node(GeoNodeOp::Transform {
            input: left_raw,
            translation: [-1.0, 0.0, 0.0],
            rotation: [0.0; 3],
            scale: [1.0; 3],
        });
        let right = graph.add_node(GeoNodeOp::Transform {
            input: left_raw,
            translation: [1.0, 0.0, 0.0],
            rotation: [0.0; 3],
            scale: [1.0; 3],
        });
        let joined = graph.add_node(GeoNodeOp::JoinGeometry {
            inputs: vec![left, right],
        });
        let welded = graph.add_node(GeoNodeOp::MergeByDistance {
            input: joined,
            threshold: 1e-4,
        });
        graph.set_output(welded);

        let before = graph.evaluate_node(joined).unwrap().into_mesh().unwrap();
        let after = graph.evaluate_mesh().unwrap();

        // Before weld: 4 + 4 = 8 vertices; 2 seam vertices at x=0 weld down to 6!
        assert_eq!(before.vertex_count(), 8);
        assert_eq!(after.vertex_count(), 6);
        assert_eq!(after.triangle_count(), 4);
    }

    #[test]
    fn cycle_detection_and_type_mismatch_errors() {
        let mut graph = GeoNodeGraph::new();
        let n0 = graph.add_node(GeoNodeOp::Grid {
            size_x: 1.0,
            size_y: 1.0,
            verts_x: 2,
            verts_y: 2,
        });
        let n1 = graph.add_node(GeoNodeOp::Transform {
            input: n0,
            translation: [0.0; 3],
            rotation: [0.0; 3],
            scale: [1.0; 3],
        });
        // Introduce cycle n0 -> n1 -> n0
        graph
            .set_node(
                n0,
                GeoNodeOp::Transform {
                    input: n1,
                    translation: [0.0; 3],
                    rotation: [0.0; 3],
                    scale: [1.0; 3],
                },
            )
            .unwrap();
        graph.set_output(n1);
        assert!(matches!(
            graph.evaluate(),
            Err(GeoEvalError::CycleDetected(_))
        ));

        // Type mismatch: feeding Points into NoiseDisplace (expects Mesh)
        let mut g2 = GeoNodeGraph::new();
        let grid = g2.add_node(GeoNodeOp::Grid {
            size_x: 2.0,
            size_y: 2.0,
            verts_x: 2,
            verts_y: 2,
        });
        let pts = g2.add_node(GeoNodeOp::ScatterPointsOnFaces {
            input: grid,
            count: 5,
            seed: 1,
            align_to_normal: false,
        });
        let bad = g2.add_node(GeoNodeOp::NoiseDisplace {
            input: pts,
            frequency: 1.0,
            amplitude: 1.0,
            octaves: 1,
            seed: 1,
            along_normal: false,
        });
        g2.set_output(bad);
        assert!(matches!(
            g2.evaluate(),
            Err(GeoEvalError::TypeMismatch {
                expected: "Mesh",
                found: "Points",
                ..
            })
        ));
    }
}
