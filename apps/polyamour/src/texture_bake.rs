// SPDX-License-Identifier: GPL-3.0-only
//! Tangent-Space Normal, Ambient Occlusion & Mean Curvature Texture Map Baker.
//!
//! Pure-Rust high-to-low-poly surface transfer pipeline for Polyamour:
//! - Rasterizes low-poly UV triangles onto `[0, width) x [0, height)`.
//! - Projects cage rays along the low-poly surface normal against a SAH [`Bvh`]
//!   built over the high-poly geometry.
//! - Encodes tangent-space normals into RGBA8 `[0..255]` (`(0, 0, 1) -> (128, 128, 255, 255)`).
//! - Evaluates cosine-weighted hemisphere raycast Ambient Occlusion in `[0.0, 1.0]`.
//! - Computes cotangent Laplace–Beltrami discrete Mean Curvature on the high-poly mesh.
//! - Applies iterative 8-connected UV gutter dilation (`dilate_uv_gutters`) so mipmaps
//!   never bleed black seams across UV island boundaries.

use sex_3d::math::{Vec2, Vec3};

use crate::bvh::{Bvh, BvhTriangle, Ray};
use crate::mesh_lod::LodMesh;

/// Indexed triangle mesh input for [`TextureBaker`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BakeMesh {
    pub positions: Vec<Vec3>,
    /// Optional per-vertex normals; computed automatically via area-weighted smoothing if empty.
    pub normals: Vec<Vec3>,
    /// Per-vertex UV coordinates in `[0.0, 1.0]^2` (required on the low-poly target mesh).
    pub uvs: Vec<Vec2>,
    pub triangles: Vec<[u32; 3]>,
}

impl BakeMesh {
    /// Create a `BakeMesh` from positions, UVs, and triangle indices (normals auto-computed).
    pub fn new(positions: Vec<Vec3>, uvs: Vec<Vec2>, triangles: Vec<[u32; 3]>) -> Self {
        let mut mesh = Self {
            positions,
            normals: Vec::new(),
            uvs,
            triangles,
        };
        mesh.normals = mesh.compute_smooth_normals();
        mesh
    }

    /// Create a `BakeMesh` with explicit vertex normals.
    pub fn with_normals(
        positions: Vec<Vec3>,
        normals: Vec<Vec3>,
        uvs: Vec<Vec2>,
        triangles: Vec<[u32; 3]>,
    ) -> Self {
        Self {
            positions,
            normals,
            uvs,
            triangles,
        }
    }

    /// Convert from a [`LodMesh`], auto-computing smooth vertex normals.
    pub fn from_lod_mesh(lod: &LodMesh) -> Self {
        Self::new(lod.positions.clone(), lod.uvs.clone(), lod.triangles.clone())
    }

    /// Compute area-weighted smooth vertex normals.
    pub fn compute_smooth_normals(&self) -> Vec<Vec3> {
        let mut accum = vec![Vec3::ZERO; self.positions.len()];
        for &[i0, i1, i2] in &self.triangles {
            let (a, b, c) = (i0 as usize, i1 as usize, i2 as usize);
            if a >= self.positions.len() || b >= self.positions.len() || c >= self.positions.len() {
                continue;
            }
            let face_n = (self.positions[b] - self.positions[a])
                .cross(self.positions[c] - self.positions[a]);
            accum[a] = accum[a] + face_n;
            accum[b] = accum[b] + face_n;
            accum[c] = accum[c] + face_n;
        }
        accum
            .into_iter()
            .map(|n| {
                let len = n.length();
                if len > 1e-12 {
                    n / len
                } else {
                    Vec3::Z
                }
            })
            .collect()
    }
}

/// Configuration for [`TextureBaker`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BakeConfig {
    /// Output texture width in pixels.
    pub width: u32,
    /// Output texture height in pixels.
    pub height: u32,
    /// Outward cage extrusion distance along `+n_low` where each projection ray starts.
    pub cage_extrusion: f32,
    /// Maximum inward search distance past the low-poly surface along `-n_low`.
    pub max_ray_distance: f32,
    /// Number of cosine-weighted hemisphere rays per texel for Ambient Occlusion.
    pub ao_samples: u32,
    /// Maximum AO occlusion ray distance.
    pub ao_max_distance: f32,
    /// Small normal offset to prevent AO self-intersection on the high-poly surface.
    pub ao_bias: f32,
    /// Number of 8-connected UV gutter dilation passes to eliminate mipmap black seams.
    pub gutter_dilation_px: u32,
    /// Curvature visualization scale factor when packing mean curvature to RGBA8.
    pub curvature_scale: f32,
}

impl Default for BakeConfig {
    fn default() -> Self {
        Self {
            width: 256,
            height: 256,
            cage_extrusion: 0.1,
            max_ray_distance: 0.25,
            ao_samples: 32,
            ao_max_distance: 1.0,
            ao_bias: 1e-4,
            gutter_dilation_px: 8,
            curvature_scale: 1.0,
        }
    }
}

/// Output texture maps produced by [`TextureBaker::bake`].
#[derive(Clone, Debug, PartialEq)]
pub struct BakedMaps {
    pub width: u32,
    pub height: u32,
    /// Tangent-space normal map packed as RGBA8 `[0..255]` (`width * height * 4` bytes).
    /// Flat tangent-space normal `(0, 0, 1)` encodes as `(128, 128, 255, 255)`.
    pub normal_rgba8: Vec<u8>,
    /// Ambient occlusion per texel in `[0.0, 1.0]` (`width * height` values; `1.0` = fully lit).
    pub ao: Vec<f32>,
    /// Discrete mean curvature per texel (`0.0` = flat, `> 0.0` = convex, `< 0.0` = concave).
    pub curvature: Vec<f32>,
    /// Coverage mask indicating texels rasterized inside low-poly UV triangles (before dilation).
    pub coverage_mask: Vec<bool>,
}

impl BakedMaps {
    /// Read the RGBA8 tangent-space normal pixel at `(x, y)`.
    #[inline]
    pub fn normal_pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let base = ((y * self.width + x) as usize) * 4;
        [
            self.normal_rgba8[base],
            self.normal_rgba8[base + 1],
            self.normal_rgba8[base + 2],
            self.normal_rgba8[base + 3],
        ]
    }

    /// Read the scalar AO value in `[0.0, 1.0]` at `(x, y)`.
    #[inline]
    pub fn ao_pixel(&self, x: u32, y: u32) -> f32 {
        self.ao[(y * self.width + x) as usize]
    }

    /// Read the signed mean curvature value at `(x, y)`.
    #[inline]
    pub fn curvature_pixel(&self, x: u32, y: u32) -> f32 {
        self.curvature[(y * self.width + x) as usize]
    }

    /// Pack the scalar AO map into grayscale RGBA8 `[0..255]`.
    pub fn ao_rgba8(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.ao.len() * 4);
        for &v in &self.ao {
            let b = (v.clamp(0.0, 1.0) * 255.0).round() as u8;
            out.extend_from_slice(&[b, b, b, 255]);
        }
        out
    }

    /// Pack the signed mean curvature map into grayscale RGBA8 `[0..255]` (`128` = flat).
    pub fn curvature_rgba8(&self, scale: f32) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.curvature.len() * 4);
        for &h in &self.curvature {
            let norm = (0.5 + 0.5 * (h * scale).clamp(-1.0, 1.0)).clamp(0.0, 1.0);
            let b = (norm * 255.0).round() as u8;
            out.extend_from_slice(&[b, b, b, 255]);
        }
        out
    }
}

/// Pack a tangent-space normal vector into RGBA8 `[0..255]`.
///
/// Flat normal `(0, 0, 1)` maps to `(128, 128, 255, 255)`.
#[inline]
pub fn pack_tangent_normal(n_ts: Vec3) -> [u8; 4] {
    let len = n_ts.length();
    let n = if len > 1e-12 { n_ts / len } else { Vec3::Z };
    let r = ((n.x.clamp(-1.0, 1.0) * 0.5 + 0.5) * 255.0).round() as u8;
    let g = ((n.y.clamp(-1.0, 1.0) * 0.5 + 0.5) * 255.0).round() as u8;
    let b = ((n.z.clamp(-1.0, 1.0) * 0.5 + 0.5) * 255.0).round() as u8;
    [r, g, b, 255]
}

/// Dilate RGBA8 UV island borders outward into uncovered gutter texels for `iterations` passes.
///
/// Each pass expands the valid mask by 1 texel using the average of all 8-connected valid
/// neighbors, preventing mipmap filtering from bleeding black background seams.
pub fn dilate_uv_gutters(
    rgba: &mut [u8],
    mask: &[bool],
    width: u32,
    height: u32,
    iterations: u32,
) {
    let w = width as usize;
    let h = height as usize;
    let total = w * h;
    if total == 0 || iterations == 0 || rgba.len() < total * 4 || mask.len() < total {
        return;
    }

    let mut cur_mask = mask[..total].to_vec();
    let mut next_mask = cur_mask.clone();
    let mut next_rgba = rgba[..total * 4].to_vec();

    const OFFSETS: [(isize, isize); 8] = [
        (-1, -1),
        (0, -1),
        (1, -1),
        (-1, 0),
        (1, 0),
        (-1, 1),
        (0, 1),
        (1, 1),
    ];

    for _ in 0..iterations {
        let mut any_changed = false;
        for y in 0..h {
            for x in 0..w {
                let idx = y * w + x;
                if cur_mask[idx] {
                    continue;
                }
                let mut sum = [0u32; 4];
                let mut count = 0u32;
                for &(dx, dy) in &OFFSETS {
                    let nx = x as isize + dx;
                    let ny = y as isize + dy;
                    if nx >= 0 && nx < w as isize && ny >= 0 && ny < h as isize {
                        let nidx = (ny as usize) * w + (nx as usize);
                        if cur_mask[nidx] {
                            let base = nidx * 4;
                            sum[0] += rgba[base] as u32;
                            sum[1] += rgba[base + 1] as u32;
                            sum[2] += rgba[base + 2] as u32;
                            sum[3] += rgba[base + 3] as u32;
                            count += 1;
                        }
                    }
                }
                if count > 0 {
                    let base = idx * 4;
                    next_rgba[base] = ((sum[0] + count / 2) / count) as u8;
                    next_rgba[base + 1] = ((sum[1] + count / 2) / count) as u8;
                    next_rgba[base + 2] = ((sum[2] + count / 2) / count) as u8;
                    next_rgba[base + 3] = ((sum[3] + count / 2) / count) as u8;
                    next_mask[idx] = true;
                    any_changed = true;
                }
            }
        }
        rgba[..total * 4].copy_from_slice(&next_rgba);
        cur_mask.copy_from_slice(&next_mask);
        if !any_changed {
            break;
        }
    }
}

/// Dilate a single-channel `f32` UV map outward into uncovered gutter texels.
pub fn dilate_uv_gutters_f32(
    values: &mut [f32],
    mask: &[bool],
    width: u32,
    height: u32,
    iterations: u32,
) {
    let w = width as usize;
    let h = height as usize;
    let total = w * h;
    if total == 0 || iterations == 0 || values.len() < total || mask.len() < total {
        return;
    }

    let mut cur_mask = mask[..total].to_vec();
    let mut next_mask = cur_mask.clone();
    let mut next_vals = values[..total].to_vec();

    const OFFSETS: [(isize, isize); 8] = [
        (-1, -1),
        (0, -1),
        (1, -1),
        (-1, 0),
        (1, 0),
        (-1, 1),
        (0, 1),
        (1, 1),
    ];

    for _ in 0..iterations {
        let mut any_changed = false;
        for y in 0..h {
            for x in 0..w {
                let idx = y * w + x;
                if cur_mask[idx] {
                    continue;
                }
                let mut sum = 0.0f32;
                let mut count = 0u32;
                for &(dx, dy) in &OFFSETS {
                    let nx = x as isize + dx;
                    let ny = y as isize + dy;
                    if nx >= 0 && nx < w as isize && ny >= 0 && ny < h as isize {
                        let nidx = (ny as usize) * w + (nx as usize);
                        if cur_mask[nidx] {
                            sum += values[nidx];
                            count += 1;
                        }
                    }
                }
                if count > 0 {
                    next_vals[idx] = sum / count as f32;
                    next_mask[idx] = true;
                    any_changed = true;
                }
            }
        }
        values[..total].copy_from_slice(&next_vals);
        cur_mask.copy_from_slice(&next_mask);
        if !any_changed {
            break;
        }
    }
}

/// High-to-low-poly texture map baker accelerated by Polyamour's SAH [`Bvh`].
#[derive(Clone, Debug)]
pub struct TextureBaker {
    config: BakeConfig,
    high_poly: BakeMesh,
    high_normals: Vec<Vec3>,
    high_curvature: Vec<f32>,
    bvh: Bvh,
}

impl TextureBaker {
    /// Prepare a baker for a high-poly source mesh by building its SAH BVH and
    /// precomputing per-vertex smooth normals and cotangent mean curvature.
    pub fn new(high_poly: BakeMesh, config: BakeConfig) -> Self {
        let high_normals = if high_poly.normals.len() == high_poly.positions.len()
            && !high_poly.normals.is_empty()
        {
            high_poly.normals.clone()
        } else {
            high_poly.compute_smooth_normals()
        };

        let high_curvature = compute_vertex_mean_curvature(&high_poly, &high_normals);

        let mut bvh_tris = Vec::with_capacity(high_poly.triangles.len());
        for (ti, &[i0, i1, i2]) in high_poly.triangles.iter().enumerate() {
            let (a, b, c) = (i0 as usize, i1 as usize, i2 as usize);
            if a < high_poly.positions.len()
                && b < high_poly.positions.len()
                && c < high_poly.positions.len()
            {
                bvh_tris.push(BvhTriangle::new(
                    high_poly.positions[a],
                    high_poly.positions[b],
                    high_poly.positions[c],
                    0,
                    ti as u32,
                ));
            }
        }
        let bvh = Bvh::build(bvh_tris);

        Self {
            config,
            high_poly,
            high_normals,
            high_curvature,
            bvh,
        }
    }

    /// Access the active [`BakeConfig`].
    #[inline]
    pub fn config(&self) -> &BakeConfig {
        &self.config
    }

    /// Bake tangent-space Normal, Ambient Occlusion, and Mean Curvature maps onto
    /// the low-poly mesh's UV layout, followed by UV gutter dilation.
    pub fn bake(&self, low_poly: &BakeMesh) -> BakedMaps {
        let w = self.config.width;
        let h = self.config.height;
        let total = (w as usize) * (h as usize);

        // Neutral defaults for any texels remaining outside the dilation radius.
        let mut normal_rgba8 = vec![0u8; total * 4];
        for px in normal_rgba8.chunks_exact_mut(4) {
            px.copy_from_slice(&[128, 128, 255, 255]);
        }
        let mut ao = vec![1.0f32; total];
        let mut curvature = vec![0.0f32; total];
        let mut coverage_mask = vec![false; total];

        if total == 0 || low_poly.uvs.len() != low_poly.positions.len() {
            return BakedMaps {
                width: w,
                height: h,
                normal_rgba8,
                ao,
                curvature,
                coverage_mask,
            };
        }

        let low_normals = if low_poly.normals.len() == low_poly.positions.len()
            && !low_poly.normals.is_empty()
        {
            low_poly.normals.clone()
        } else {
            low_poly.compute_smooth_normals()
        };

        let inv_w = 1.0 / w as f32;
        let inv_h = 1.0 / h as f32;
        let ray_max_t = (self.config.cage_extrusion + self.config.max_ray_distance).max(1e-4);

        for &[i0, i1, i2] in &low_poly.triangles {
            let (a, b, c) = (i0 as usize, i1 as usize, i2 as usize);
            if a >= low_poly.positions.len()
                || b >= low_poly.positions.len()
                || c >= low_poly.positions.len()
            {
                continue;
            }

            let p0 = low_poly.positions[a];
            let p1 = low_poly.positions[b];
            let p2 = low_poly.positions[c];

            let n0 = low_normals[a];
            let n1 = low_normals[b];
            let n2 = low_normals[c];

            let uv0 = low_poly.uvs[a];
            let uv1 = low_poly.uvs[b];
            let uv2 = low_poly.uvs[c];

            let area2 = edge_fn_2d(uv0, uv1, uv2);
            if area2.abs() < 1e-10 {
                continue;
            }
            let inv_area2 = 1.0 / area2;

            // Precompute triangle tangent & bitangent directions from UV derivatives.
            let dp1 = p1 - p0;
            let dp2 = p2 - p0;
            let duv1 = uv1 - uv0;
            let duv2 = uv2 - uv0;
            let det = duv1.x * duv2.y - duv1.y * duv2.x;
            let (raw_t, raw_b) = if det.abs() > 1e-10 {
                let inv_det = 1.0 / det;
                (
                    (dp1 * duv2.y - dp2 * duv1.y) * inv_det,
                    (dp2 * duv1.x - dp1 * duv2.x) * inv_det,
                )
            } else {
                (Vec3::ZERO, Vec3::ZERO)
            };

            let min_u = uv0.x.min(uv1.x).min(uv2.x);
            let max_u = uv0.x.max(uv1.x).max(uv2.x);
            let min_v = uv0.y.min(uv1.y).min(uv2.y);
            let max_v = uv0.y.max(uv1.y).max(uv2.y);

            let x0 = ((min_u * w as f32).floor() as isize).clamp(0, w as isize - 1) as u32;
            let x1 = ((max_u * w as f32).ceil() as isize).clamp(0, w as isize - 1) as u32;
            let y0 = ((min_v * h as f32).floor() as isize).clamp(0, h as isize - 1) as u32;
            let y1 = ((max_v * h as f32).ceil() as isize).clamp(0, h as isize - 1) as u32;

            for py in y0..=y1 {
                let v_coord = (py as f32 + 0.5) * inv_h;
                for px in x0..=x1 {
                    let u_coord = (px as f32 + 0.5) * inv_w;
                    let p_uv = Vec2::new(u_coord, v_coord);

                    let w0 = edge_fn_2d(uv1, uv2, p_uv) * inv_area2;
                    let w1 = edge_fn_2d(uv2, uv0, p_uv) * inv_area2;
                    let w2 = 1.0 - w0 - w1;

                    if w0 < -1e-5 || w1 < -1e-5 || w2 < -1e-5 {
                        continue;
                    }

                    let p_low = p0 * w0 + p1 * w1 + p2 * w2;
                    let n_low = normalize_or(n0 * w0 + n1 * w1 + n2 * w2, Vec3::Z);

                    // Orthonormal TBN frame at this texel.
                    let (t_vec, b_vec) = build_tbn_basis(n_low, raw_t, raw_b);

                    // Cage ray projection from outer cage inward along -n_low.
                    let cage_origin = p_low + n_low * self.config.cage_extrusion;
                    let cage_ray = Ray::new(cage_origin, -n_low);

                    let (p_high, n_high, curv_high) =
                        if let Some(hit) = self.bvh.raycast(cage_ray, 0.0, ray_max_t) {
                            let hti = hit.prim_id as usize;
                            let [hi0, hi1, hi2] = self.high_poly.triangles[hti];
                            let hw0 = (1.0 - hit.u - hit.v).clamp(0.0, 1.0);
                            let hw1 = hit.u.clamp(0.0, 1.0);
                            let hw2 = hit.v.clamp(0.0, 1.0);

                            let interp_n = normalize_or(
                                self.high_normals[hi0 as usize] * hw0
                                    + self.high_normals[hi1 as usize] * hw1
                                    + self.high_normals[hi2 as usize] * hw2,
                                hit.normal,
                            );
                            let interp_curv = self.high_curvature[hi0 as usize] * hw0
                                + self.high_curvature[hi1 as usize] * hw1
                                + self.high_curvature[hi2 as usize] * hw2;
                            (hit.position, interp_n, interp_curv)
                        } else {
                            (p_low, n_low, 0.0)
                        };

                    // Transform high-poly normal into low-poly tangent space.
                    let n_ts = Vec3::new(
                        n_high.dot(t_vec),
                        n_high.dot(b_vec),
                        n_high.dot(n_low),
                    );
                    let packed = pack_tangent_normal(n_ts);

                    // Cosine-weighted hemisphere raycast Ambient Occlusion.
                    let ao_val = self.sample_ao(p_high, n_high, px, py);

                    let idx = (py as usize) * (w as usize) + (px as usize);
                    let base = idx * 4;
                    normal_rgba8[base..base + 4].copy_from_slice(&packed);
                    ao[idx] = ao_val;
                    curvature[idx] = curv_high;
                    coverage_mask[idx] = true;
                }
            }
        }

        // Apply UV gutter edge dilation so mipmaps never bleed black seams.
        if self.config.gutter_dilation_px > 0 {
            dilate_uv_gutters(
                &mut normal_rgba8,
                &coverage_mask,
                w,
                h,
                self.config.gutter_dilation_px,
            );
            dilate_uv_gutters_f32(
                &mut ao,
                &coverage_mask,
                w,
                h,
                self.config.gutter_dilation_px,
            );
            dilate_uv_gutters_f32(
                &mut curvature,
                &coverage_mask,
                w,
                h,
                self.config.gutter_dilation_px,
            );
        }

        BakedMaps {
            width: w,
            height: h,
            normal_rgba8,
            ao,
            curvature,
            coverage_mask,
        }
    }

    /// Evaluate cosine-weighted hemisphere ambient occlusion in `[0.0, 1.0]` at `(p, n)`.
    fn sample_ao(&self, p: Vec3, n: Vec3, px: u32, py: u32) -> f32 {
        let samples = self.config.ao_samples;
        if samples == 0 {
            return 1.0;
        }
        let (t, b) = orthonormal_basis(n);
        let origin = p + n * self.config.ao_bias;
        let max_dist = self.config.ao_max_distance.max(1e-4);

        // Deterministic per-texel Cranley–Patterson rotation for noise-free Hammersley sampling.
        let rot = hash_u32_to_unit(px.wrapping_mul(73856093) ^ py.wrapping_mul(19349663));
        let mut occluded = 0u32;

        for s in 0..samples {
            let u1 = ((s as f32 + 0.5) / samples as f32 + rot).fract();
            let u2 = (radical_inverse_vdc(s) + rot * 1.618_034).fract();

            // Cosine-weighted hemisphere direction in local tangent space.
            let r = u1.sqrt();
            let phi = std::f32::consts::TAU * u2;
            let lx = r * phi.cos();
            let ly = r * phi.sin();
            let lz = (1.0 - u1).max(0.0).sqrt();

            let dir = normalize_or(t * lx + b * ly + n * lz, n);
            let ray = Ray::new(origin, dir);
            if self.bvh.raycast(ray, self.config.ao_bias, max_dist).is_some() {
                occluded += 1;
            }
        }

        (1.0 - (occluded as f32) / (samples as f32)).clamp(0.0, 1.0)
    }
}

/// Compute discrete per-vertex mean curvature `H` via the cotangent Laplace–Beltrami operator.
///
/// Sign convention: `H = -0.5 * (L(v) · n)`, so convex surfaces (e.g. sphere of radius `R`)
/// yield positive curvature `H ≈ +1/R`, flat planes yield `H = 0`, and concave regions yield `H < 0`.
fn compute_vertex_mean_curvature(mesh: &BakeMesh, normals: &[Vec3]) -> Vec<f32> {
    let n_verts = mesh.positions.len();
    let mut laplacian = vec![Vec3::ZERO; n_verts];
    let mut dual_area = vec![0.0f32; n_verts];

    for &[i0, i1, i2] in &mesh.triangles {
        let (a, b, c) = (i0 as usize, i1 as usize, i2 as usize);
        if a >= n_verts || b >= n_verts || c >= n_verts {
            continue;
        }
        let p0 = mesh.positions[a];
        let p1 = mesh.positions[b];
        let p2 = mesh.positions[c];

        let tri_area = 0.5 * (p1 - p0).cross(p2 - p0).length();
        if tri_area < 1e-12 {
            continue;
        }
        let third_area = tri_area / 3.0;
        dual_area[a] += third_area;
        dual_area[b] += third_area;
        dual_area[c] += third_area;

        let cot0 = cotangent_clamped(p1 - p0, p2 - p0);
        let cot1 = cotangent_clamped(p2 - p1, p0 - p1);
        let cot2 = cotangent_clamped(p0 - p2, p1 - p2);

        // Edge (b, c) opposite a
        laplacian[b] = laplacian[b] + (p2 - p1) * cot0;
        laplacian[c] = laplacian[c] + (p1 - p2) * cot0;

        // Edge (c, a) opposite b
        laplacian[c] = laplacian[c] + (p0 - p2) * cot1;
        laplacian[a] = laplacian[a] + (p2 - p0) * cot1;

        // Edge (a, b) opposite c
        laplacian[a] = laplacian[a] + (p1 - p0) * cot2;
        laplacian[b] = laplacian[b] + (p0 - p1) * cot2;
    }

    let mut out = vec![0.0f32; n_verts];
    for i in 0..n_verts {
        if dual_area[i] > 1e-12 {
            let l_vec = laplacian[i] / (2.0 * dual_area[i]);
            out[i] = -0.5 * l_vec.dot(normals[i]);
        }
    }
    out
}

#[inline]
fn cotangent_clamped(u: Vec3, v: Vec3) -> f32 {
    let cross_len = u.cross(v).length();
    if cross_len < 1e-10 {
        0.0
    } else {
        (u.dot(v) / cross_len).clamp(0.0, 1e3)
    }
}

#[inline]
fn edge_fn_2d(a: Vec2, b: Vec2, c: Vec2) -> f32 {
    (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x)
}

#[inline]
fn normalize_or(v: Vec3, fallback: Vec3) -> Vec3 {
    let len = v.length();
    if len > 1e-12 { v / len } else { fallback }
}

/// Build an orthonormal tangent/bitangent pair `(T, B)` aligned with UV derivatives `raw_t, raw_b`.
#[inline]
fn build_tbn_basis(n: Vec3, raw_t: Vec3, raw_b: Vec3) -> (Vec3, Vec3) {
    let ortho_t = raw_t - n * n.dot(raw_t);
    let len = ortho_t.length();
    if len > 1e-8 {
        let t = ortho_t / len;
        let sign = if n.cross(t).dot(raw_b) < 0.0 { -1.0 } else { 1.0 };
        let b = n.cross(t) * sign;
        (t, b)
    } else {
        orthonormal_basis(n)
    }
}

/// Construct an arbitrary orthonormal tangent frame `(T, B)` from unit normal `n`.
#[inline]
fn orthonormal_basis(n: Vec3) -> (Vec3, Vec3) {
    let up = if n.z.abs() < 0.999 { Vec3::Z } else { Vec3::X };
    let t = normalize_or(up.cross(n), Vec3::X);
    let b = n.cross(t);
    (t, b)
}

/// Van der Corput radical inverse in base 2 for Hammersley quasi-random sampling.
#[inline]
fn radical_inverse_vdc(mut bits: u32) -> f32 {
    bits = bits.rotate_right(16);
    bits = ((bits & 0x5555_5555) << 1) | ((bits & 0xAAAA_AAAA) >> 1);
    bits = ((bits & 0x3333_3333) << 2) | ((bits & 0xCCCC_CCCC) >> 2);
    bits = ((bits & 0x0F0F_0F0F) << 4) | ((bits & 0xF0F0_F0F0) >> 4);
    bits = ((bits & 0x00FF_00FF) << 8) | ((bits & 0xFF00_FF00) >> 8);
    (bits as f32) * 2.328_306_4e-10
}

#[inline]
fn hash_u32_to_unit(mut x: u32) -> f32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb_352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846c_a68b);
    x ^= x >> 16;
    (x as f32) * (1.0 / 4_294_967_296.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a unit square quad in the XY plane (`z = z_val`, facing `+Z`) mapped to `[uv_min, uv_max]^2`.
    fn make_quad(z_val: f32, uv_min: f32, uv_max: f32) -> BakeMesh {
        let positions = vec![
            Vec3::new(-1.0, -1.0, z_val),
            Vec3::new(1.0, -1.0, z_val),
            Vec3::new(1.0, 1.0, z_val),
            Vec3::new(-1.0, 1.0, z_val),
        ];
        let uvs = vec![
            Vec2::new(uv_min, uv_min),
            Vec2::new(uv_max, uv_min),
            Vec2::new(uv_max, uv_max),
            Vec2::new(uv_min, uv_max),
        ];
        let triangles = vec![[0, 1, 2], [0, 2, 3]];
        BakeMesh::new(positions, uvs, triangles)
    }

    /// Build a subdivided dome mesh on `[-1, 1]^2` for non-flat normal and curvature bake tests.
    fn make_dome(n: usize, height: f32) -> BakeMesh {
        let mut positions = Vec::with_capacity((n + 1) * (n + 1));
        let mut uvs = Vec::with_capacity((n + 1) * (n + 1));
        for j in 0..=n {
            let v = j as f32 / n as f32;
            for i in 0..=n {
                let u = i as f32 / n as f32;
                let x = u * 2.0 - 1.0;
                let y = v * 2.0 - 1.0;
                let z = height * (1.0 - x * x).max(0.0) * (1.0 - y * y).max(0.0);
                positions.push(Vec3::new(x, y, z));
                uvs.push(Vec2::new(u, v));
            }
        }
        let mut triangles = Vec::with_capacity(n * n * 2);
        let stride = n + 1;
        for j in 0..n {
            for i in 0..n {
                let v00 = (j * stride + i) as u32;
                let v10 = (j * stride + i + 1) as u32;
                let v01 = ((j + 1) * stride + i) as u32;
                let v11 = ((j + 1) * stride + i + 1) as u32;
                triangles.push([v00, v10, v11]);
                triangles.push([v00, v11, v01]);
            }
        }
        BakeMesh::new(positions, uvs, triangles)
    }

    #[test]
    fn flat_tangent_space_normal_encodes_as_128_128_255() {
        assert_eq!(pack_tangent_normal(Vec3::Z), [128, 128, 255, 255]);

        let low = make_quad(0.0, 0.1, 0.9);
        let high = make_quad(0.01, 0.0, 1.0);
        let cfg = BakeConfig {
            width: 32,
            height: 32,
            cage_extrusion: 0.1,
            max_ray_distance: 0.2,
            ao_samples: 16,
            gutter_dilation_px: 4,
            ..Default::default()
        };

        let baker = TextureBaker::new(high, cfg);
        let maps = baker.bake(&low);

        // Center texel is inside the UV island and projects onto the flat high-poly quad.
        let center = maps.normal_pixel(16, 16);
        assert_eq!(center, [128, 128, 255, 255]);
        assert!((maps.curvature_pixel(16, 16)).abs() < 1e-4);
    }

    #[test]
    fn ao_is_in_unit_range_and_occluder_darkens_ambient_occlusion() {
        // Open flat plane -> unoccluded AO should be 1.0.
        let low = make_quad(0.0, 0.0, 1.0);
        let open_high = make_quad(0.0, 0.0, 1.0);
        let cfg = BakeConfig {
            width: 16,
            height: 16,
            ao_samples: 32,
            ao_max_distance: 2.0,
            gutter_dilation_px: 2,
            ..Default::default()
        };

        let open_maps = TextureBaker::new(open_high, cfg).bake(&low);
        for &v in &open_maps.ao {
            assert!((0.0..=1.0).contains(&v), "AO out of [0, 1]: {v}");
        }
        assert!(
            open_maps.ao_pixel(8, 8) > 0.99,
            "open plane should be unoccluded, got {}",
            open_maps.ao_pixel(8, 8)
        );

        // Add a ceiling quad directly above at z = 0.25 -> should strongly occlude the center.
        let mut occluded_high = make_quad(0.0, 0.0, 1.0);
        let base_idx = occluded_high.positions.len() as u32;
        occluded_high.positions.extend_from_slice(&[
            Vec3::new(-1.0, -1.0, 0.25),
            Vec3::new(1.0, -1.0, 0.25),
            Vec3::new(1.0, 1.0, 0.25),
            Vec3::new(-1.0, 1.0, 0.25),
        ]);
        occluded_high.uvs.extend_from_slice(&[
            Vec2::new(0.0, 0.0),
            Vec2::new(1.0, 0.0),
            Vec2::new(1.0, 1.0),
            Vec2::new(0.0, 1.0),
        ]);
        occluded_high.triangles.push([base_idx, base_idx + 1, base_idx + 2]);
        occluded_high.triangles.push([base_idx, base_idx + 2, base_idx + 3]);
        occluded_high.normals = occluded_high.compute_smooth_normals();

        let occ_maps = TextureBaker::new(occluded_high, cfg).bake(&low);
        for &v in &occ_maps.ao {
            assert!((0.0..=1.0).contains(&v), "AO out of [0, 1]: {v}");
        }
        assert!(
            occ_maps.ao_pixel(8, 8) < 0.3,
            "occluded plane center should have low AO, got {}",
            occ_maps.ao_pixel(8, 8)
        );
    }

    #[test]
    fn dome_high_poly_produces_positive_curvature_and_tilted_normals() {
        let low = make_quad(0.0, 0.0, 1.0);
        let high = make_dome(16, 0.35);
        let cfg = BakeConfig {
            width: 32,
            height: 32,
            cage_extrusion: 0.5,
            max_ray_distance: 0.6,
            ao_samples: 8,
            gutter_dilation_px: 2,
            ..Default::default()
        };

        let maps = TextureBaker::new(high, cfg).bake(&low);

        // Apex of the convex dome at the center has positive mean curvature.
        let apex_curv = maps.curvature_pixel(16, 16);
        assert!(
            apex_curv > 0.1,
            "convex dome apex should have positive mean curvature, got {apex_curv}"
        );

        // Off-center slope on the +X side tilts normal toward +X (R > 128).
        let right_slope = maps.normal_pixel(24, 16);
        assert!(
            right_slope[0] > 135,
            "expected +X slope to have R > 135, got {:?}",
            right_slope
        );
    }

    #[test]
    fn uv_gutter_dilation_eliminates_black_seams_around_islands() {
        let width = 16u32;
        let height = 16u32;
        let total = (width * height) as usize;

        // Black background outside a 4x4 island in the center (x in 6..10, y in 6..10).
        let mut rgba = vec![0u8; total * 4];
        let mut mask = vec![false; total];
        let island_color = [200u8, 140, 250, 255];

        for y in 6..10 {
            for x in 6..10 {
                let idx = (y * width + x) as usize;
                mask[idx] = true;
                rgba[idx * 4..idx * 4 + 4].copy_from_slice(&island_color);
            }
        }

        // Before dilation, adjacent gutter pixel (5, 7) is black.
        let gutter_idx = (7 * width + 5) as usize;
        assert_eq!(&rgba[gutter_idx * 4..gutter_idx * 4 + 4], &[0, 0, 0, 0]);

        dilate_uv_gutters(&mut rgba, &mask, width, height, 3);

        // Within 3 pixels of the island (x in 3..13, y in 3..13), all gutter pixels are filled.
        for y in 3..13 {
            for x in 3..13 {
                let idx = (y * width + x) as usize;
                assert_eq!(
                    &rgba[idx * 4..idx * 4 + 4],
                    &island_color,
                    "gutter pixel ({x}, {y}) was not dilated"
                );
            }
        }
        // Pixels outside the 3-texel dilation band remain untouched.
        assert_eq!(&rgba[0..4], &[0, 0, 0, 0]);
    }
}
