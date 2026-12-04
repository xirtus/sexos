// SPDX-License-Identifier: GPL-3.0-only
//! Cycles-style progressive Monte Carlo Path Tracer for Polyamour.
//!
//! Pure-Rust, zero-external-dependency physically based path tracer built on
//! Polyamour's SAH [`Bvh`](crate::bvh::Bvh) and [`pbr`](crate::pbr) math:
//! - Deterministic per-pixel [`Pcg32`] RNG + Cranley-Patterson rotated Halton
//!   (bases 2, 3) sub-pixel jitter.
//! - Cosine-weighted Lambertian diffuse and Trowbridge-Reitz GGX microfacet
//!   specular importance sampling with exact Smith G2 shadowing-masking.
//! - Next-Event Estimation (direct light sampling) combined with BSDF sampling
//!   via Multiple Importance Sampling (Power heuristic, `beta = 2`).
//! - Russian Roulette path termination after a configurable bounce depth.
//! - Firefly luminance clamping, progressive Welford running-mean & variance
//!   accumulation ([`PtAccumulator`]), and G-buffer (albedo, normal, depth)
//!   output for [`denoise_atrous`](crate::denoise_atrous).

use std::f32::consts::PI;

use sex_3d::math::{Mat4, Vec3};
use sex_3d::mesh::Mesh;

use crate::bvh::{triangles_from_mesh, Bvh, BvhTriangle, Ray, RayHit};
use crate::pbr::{
    srgb_to_u32, tonemap_and_encode_srgb, D_GGX, F_Schlick, PbrMaterial, DIELECTRIC_F0,
    MIN_ROUGHNESS,
};

const RAY_OFFSET: f32 = 1e-4;
const SHADOW_EPS: f32 = 2e-4;

// ---------------------------------------------------------------------------
// Deterministic PCG32 RNG & Halton Low-Discrepancy Jitter
// ---------------------------------------------------------------------------

/// Deterministic PCG-XSH-RR 32-bit pseudo-random number generator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pcg32 {
    state: u64,
    inc: u64,
}

impl Pcg32 {
    /// Create a new PCG32 generator from a 64-bit seed and stream sequence ID.
    pub fn new(seed: u64, seq: u64) -> Self {
        let mut rng = Self {
            state: 0,
            inc: (seq << 1) | 1,
        };
        let _ = rng.next_u32();
        rng.state = rng.state.wrapping_add(seed);
        let _ = rng.next_u32();
        rng
    }

    /// Deterministically seed a per-pixel, per-sample RNG using SplitMix64 mixing
    /// so adjacent pixels and successive samples are statistically uncorrelated.
    pub fn seed_for_pixel(base_seed: u64, x: u32, y: u32, sample_idx: u32) -> Self {
        let pixel_key = ((x as u64) << 32) | (y as u64);
        let s0 = splitmix64(base_seed ^ pixel_key.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let s1 = splitmix64(
            s0 ^ (sample_idx as u64)
                .wrapping_add(1)
                .wrapping_mul(0xBF58_476D_1CE4_E5B9),
        );
        Self::new(s1, pixel_key ^ 0x94D0_49BB_1331_11EB)
    }

    /// Advance the generator and return a uniformly distributed `u32`.
    #[inline]
    pub fn next_u32(&mut self) -> u32 {
        let oldstate = self.state;
        self.state = oldstate
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(self.inc);
        let xorshifted = (((oldstate >> 18) ^ oldstate) >> 27) as u32;
        let rot = (oldstate >> 59) as u32;
        xorshifted.rotate_right(rot)
    }

    /// Uniform `f32` in `[0.0, 1.0)`.
    #[inline]
    pub fn next_f32(&mut self) -> f32 {
        // 24-bit mantissa precision, strictly < 1.0.
        ((self.next_u32() >> 8) as f32) * (1.0 / 16_777_216.0)
    }

    /// Pair of independent uniform `f32` values in `[0.0, 1.0)`.
    #[inline]
    pub fn next_f32_2(&mut self) -> (f32, f32) {
        (self.next_f32(), self.next_f32())
    }
}

#[inline]
fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

/// 1D radical-inverse Halton sequence value in `[0.0, 1.0)` for `index >= 1`.
#[inline]
pub fn halton(mut index: u32, base: u32) -> f32 {
    debug_assert!(base >= 2);
    let mut f = 1.0f32;
    let mut r = 0.0f32;
    let inv_base = 1.0 / (base as f32);
    while index > 0 {
        f *= inv_base;
        r += f * ((index % base) as f32);
        index /= base;
    }
    r
}

/// 2D Halton low-discrepancy sample (bases 2 and 3) with optional Cranley-Patterson
/// per-pixel toroidal shift `(rot_x, rot_y)` in `[0.0, 1.0)`.
#[inline]
pub fn halton_2d_shifted(sample_idx: u32, rot_x: f32, rot_y: f32) -> (f32, f32) {
    let idx = sample_idx.saturating_add(1);
    let u = (halton(idx, 2) + rot_x).fract();
    let v = (halton(idx, 3) + rot_y).fract();
    (u, v)
}

// ---------------------------------------------------------------------------
// Multiple Importance Sampling (MIS) & Color Helpers
// ---------------------------------------------------------------------------

/// Multiple Importance Sampling Power heuristic (`beta = 2`) for single-sample
/// strategies with densities `pdf_a` and `pdf_b`.
///
/// Satisfies `mis_power_heuristic(a, b) + mis_power_heuristic(b, a) == 1.0`
/// whenever `a > 0.0 || b > 0.0`.
#[inline]
pub fn mis_power_heuristic(pdf_a: f32, pdf_b: f32) -> f32 {
    let a = (pdf_a.max(0.0)) as f64;
    let b = (pdf_b.max(0.0)) as f64;
    let a2 = a * a;
    let b2 = b * b;
    let denom = a2 + b2;
    if denom <= 0.0 || !denom.is_finite() {
        0.0
    } else {
        (a2 / denom) as f32
    }
}

/// Rec.709 linear RGB luminance.
#[inline]
pub fn luminance(c: Vec3) -> f32 {
    0.2126 * c.x + 0.7152 * c.y + 0.0722 * c.z
}

/// Hue-preserving firefly luminance clamp. Clamps non-finite radiance to zero.
/// Passing `max_luminance <= 0.0` disables clamping (still sanitizes NaN/Inf).
#[inline]
pub fn clamp_firefly(color: Vec3, max_luminance: f32) -> Vec3 {
    if !color.x.is_finite() || !color.y.is_finite() || !color.z.is_finite() {
        return Vec3::ZERO;
    }
    let c = Vec3::new(color.x.max(0.0), color.y.max(0.0), color.z.max(0.0));
    if max_luminance <= 0.0 {
        return c;
    }
    let lum = luminance(c);
    if lum > max_luminance {
        c * (max_luminance / lum)
    } else {
        c
    }
}

// ---------------------------------------------------------------------------
// Orthonormal Basis & Microfacet Math
// ---------------------------------------------------------------------------

/// Branchless right-handed orthonormal basis `(tangent, bitangent)` around unit `n`
/// (Duff et al. 2017).
#[inline]
fn build_onb(n: Vec3) -> (Vec3, Vec3) {
    let sign = if n.z >= 0.0 { 1.0 } else { -1.0 };
    let a = -1.0 / (sign + n.z);
    let b = n.x * n.y * a;
    let tangent = Vec3::new(1.0 + sign * n.x * n.x * a, sign * b, -sign * n.x);
    let bitangent = Vec3::new(b, sign + n.y * n.y * a, -n.y);
    (tangent, bitangent)
}

/// Exact Smith G1 shadowing/masking term for Trowbridge-Reitz GGX (`alpha = roughness^2`).
#[inline]
fn smith_g1_ggx(n_dot_x: f32, alpha: f32) -> f32 {
    let ndx = n_dot_x.clamp(0.0, 1.0);
    if ndx <= 0.0 {
        return 0.0;
    }
    let a2 = alpha * alpha;
    let ndx2 = ndx * ndx;
    (2.0 * ndx) / (ndx + (a2 + (1.0 - a2) * ndx2).sqrt())
}

/// Exact separable Smith G2 shadowing-masking term for GGX (`G1(v) * G1(l)`).
#[inline]
fn smith_g2_ggx(n_dot_v: f32, n_dot_l: f32, alpha: f32) -> f32 {
    smith_g1_ggx(n_dot_v, alpha) * smith_g1_ggx(n_dot_l, alpha)
}

/// Cosine-weighted hemisphere sampling around unit normal `n`.
/// Returns `(world_dir, pdf)`.
#[inline]
pub fn sample_cosine_hemisphere(n: Vec3, u1: f32, u2: f32) -> (Vec3, f32) {
    let r = u1.clamp(0.0, 1.0).sqrt();
    let phi = 2.0 * PI * u2;
    let x = r * phi.cos();
    let y = r * phi.sin();
    let z = (1.0 - u1).max(0.0).sqrt();
    let (t, b) = build_onb(n);
    let dir = (t * x + b * y + n * z).normalize();
    let pdf = z / PI;
    (dir, pdf)
}

/// Trowbridge-Reitz GGX half-vector importance sampling around unit normal `n`.
/// Returns unit half-vector `H` in world space.
#[inline]
pub fn sample_ggx_half_vector(n: Vec3, roughness: f32, u1: f32, u2: f32) -> Vec3 {
    let r = roughness.clamp(MIN_ROUGHNESS, 1.0);
    let a = r * r;
    let a2 = a * a;
    let phi = 2.0 * PI * u2;
    let u1c = u1.clamp(0.0, 0.999_999);
    let cos_theta = ((1.0 - u1c) / (1.0 + (a2 - 1.0) * u1c)).max(0.0).sqrt();
    let sin_theta = (1.0 - cos_theta * cos_theta).max(0.0).sqrt();
    let (t, b) = build_onb(n);
    (t * (sin_theta * phi.cos()) + b * (sin_theta * phi.sin()) + n * cos_theta).normalize()
}

// ---------------------------------------------------------------------------
// Material (`PtMaterial`)
// ---------------------------------------------------------------------------

/// Physically based Cycles-style surface material for path tracing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PtMaterial {
    /// Linear RGB albedo (dielectric) or specular reflectance tint (metallic).
    pub base_color: Vec3,
    /// Metallic factor in `[0.0, 1.0]`.
    pub metallic: f32,
    /// Perceptual roughness in `[0.0, 1.0]`.
    pub roughness: f32,
    /// Dielectric specular IOR scale in `[0.0, 1.0]` (`1.0` = standard 4% F0, `0.0` = pure Lambertian).
    pub specular: f32,
    /// Linear RGB emitted radiance.
    pub emission: Vec3,
}

impl Default for PtMaterial {
    fn default() -> Self {
        Self {
            base_color: Vec3::splat(0.8),
            metallic: 0.0,
            roughness: 0.5,
            specular: 1.0,
            emission: Vec3::ZERO,
        }
    }
}

/// Result of importance-sampling a [`PtMaterial`] BSDF lobe.
#[derive(Clone, Copy, Debug)]
pub struct BrdfSample {
    /// Sampled outgoing light direction (unit vector in world space).
    pub dir: Vec3,
    /// Evaluated BSDF value `f(v, l)` (without `cos(theta)`).
    pub brdf: Vec3,
    /// Combined mixture PDF `p(l)` with respect to solid angle.
    pub pdf: f32,
}

impl PtMaterial {
    /// Pure Lambertian diffuse surface (zero specular reflection).
    pub const fn lambertian(base_color: Vec3) -> Self {
        Self {
            base_color,
            metallic: 0.0,
            roughness: 1.0,
            specular: 0.0,
            emission: Vec3::ZERO,
        }
    }

    /// Standard dielectric surface (4% normal-incidence Fresnel + diffuse).
    pub const fn dielectric(base_color: Vec3, roughness: f32) -> Self {
        Self {
            base_color,
            metallic: 0.0,
            roughness,
            specular: 1.0,
            emission: Vec3::ZERO,
        }
    }

    /// Conductor / metallic surface.
    pub const fn metal(base_color: Vec3, roughness: f32) -> Self {
        Self {
            base_color,
            metallic: 1.0,
            roughness,
            specular: 1.0,
            emission: Vec3::ZERO,
        }
    }

    /// Pure emissive surface.
    pub const fn emissive(emission: Vec3) -> Self {
        Self {
            base_color: Vec3::ZERO,
            metallic: 0.0,
            roughness: 1.0,
            specular: 0.0,
            emission,
        }
    }

    /// Convert from Polyamour's [`PbrMaterial`].
    pub fn from_pbr(pbr: &PbrMaterial) -> Self {
        Self {
            base_color: Vec3::from_array(pbr.base_color),
            metallic: pbr.metallic,
            roughness: pbr.roughness,
            specular: 1.0,
            emission: Vec3::from_array(pbr.emissive),
        }
    }

    /// Normal-incidence Fresnel reflectance `F0`.
    #[inline]
    pub fn f0(&self) -> Vec3 {
        let m = self.metallic.clamp(0.0, 1.0);
        let s = self.specular.clamp(0.0, 1.0);
        let dielectric = Vec3::from_array(DIELECTRIC_F0) * s;
        dielectric.lerp(self.base_color, m)
    }

    /// Probability of choosing the GGX specular lobe over the cosine diffuse lobe.
    #[inline]
    pub fn specular_lobe_prob(&self, n_dot_v: f32) -> f32 {
        let m = self.metallic.clamp(0.0, 1.0);
        let s = self.specular.clamp(0.0, 1.0);
        if m >= 1.0 {
            return 1.0;
        }
        if s <= 0.0 && m <= 0.0 {
            return 0.0;
        }
        let f0 = self.f0();
        let f = Vec3::from_array(F_Schlick(n_dot_v.clamp(0.0, 1.0), f0.to_array()));
        let spec_w = luminance(f).max(0.0);
        let diff_w = ((1.0 - m) * (1.0 - spec_w).max(0.0) * luminance(self.base_color)).max(0.0);
        let total = spec_w + diff_w;
        if total <= 1e-6 {
            0.5
        } else {
            (spec_w / total).clamp(0.05, 0.95)
        }
    }

    /// Evaluate the combined Cook-Torrance GGX + Lambertian BRDF `f(v, l)`.
    pub fn eval_brdf(&self, n: Vec3, v: Vec3, l: Vec3) -> Vec3 {
        let n_dot_v = n.dot(v);
        let n_dot_l = n.dot(l);
        if n_dot_v <= 0.0 || n_dot_l <= 0.0 {
            return Vec3::ZERO;
        }

        let m = self.metallic.clamp(0.0, 1.0);
        let s = self.specular.clamp(0.0, 1.0);
        if m <= 0.0 && s <= 0.0 {
            return self.base_color * (1.0 / PI);
        }

        let h_raw = v + l;
        let h_len_sq = h_raw.length_squared();
        let h = if h_len_sq > 1e-12 {
            h_raw / h_len_sq.sqrt()
        } else {
            n
        };

        let n_dot_h = n.dot(h).max(0.0);
        let v_dot_h = v.dot(h).max(0.0);
        let roughness = self.roughness.clamp(MIN_ROUGHNESS, 1.0);
        let alpha = roughness * roughness;

        let f0 = self.f0();
        let f = Vec3::from_array(F_Schlick(v_dot_h, f0.to_array()));
        let d = D_GGX(n_dot_h, roughness);
        let g = smith_g2_ggx(n_dot_v, n_dot_l, alpha);
        let spec = f * ((d * g) / (4.0 * n_dot_v * n_dot_l).max(1e-7));

        let kd = (Vec3::ONE - f) * (1.0 - m);
        let diff = kd.mul_elem(self.base_color) * (1.0 / PI);

        diff + spec
    }

    /// Combined solid-angle sampling PDF `p(l | v)` matching [`sample_brdf`](Self::sample_brdf).
    pub fn pdf(&self, n: Vec3, v: Vec3, l: Vec3) -> f32 {
        let n_dot_v = n.dot(v);
        let n_dot_l = n.dot(l);
        if n_dot_v <= 0.0 || n_dot_l <= 0.0 {
            return 0.0;
        }

        let p_spec = self.specular_lobe_prob(n_dot_v);
        let pdf_diff = n_dot_l / PI;
        if p_spec <= 0.0 {
            return pdf_diff;
        }

        let h_raw = v + l;
        let h_len_sq = h_raw.length_squared();
        let pdf_spec = if h_len_sq > 1e-12 {
            let h = h_raw / h_len_sq.sqrt();
            let n_dot_h = n.dot(h).max(0.0);
            let v_dot_h = v.dot(h).max(0.0);
            let roughness = self.roughness.clamp(MIN_ROUGHNESS, 1.0);
            let d = D_GGX(n_dot_h, roughness);
            (d * n_dot_h) / (4.0 * v_dot_h).max(1e-7)
        } else {
            0.0
        };

        p_spec * pdf_spec + (1.0 - p_spec) * pdf_diff
    }

    /// Importance-sample an outgoing direction `l` from the diffuse/GGX mixture BSDF.
    pub fn sample_brdf(&self, n: Vec3, v: Vec3, rng: &mut Pcg32) -> Option<BrdfSample> {
        let n_dot_v = n.dot(v);
        if n_dot_v <= 0.0 {
            return None;
        }

        let p_spec = self.specular_lobe_prob(n_dot_v);
        let u_lobe = rng.next_f32();
        let (u1, u2) = rng.next_f32_2();

        let dir = if u_lobe < p_spec {
            let h = sample_ggx_half_vector(n, self.roughness, u1, u2);
            let reflected = h * (2.0 * v.dot(h)) - v;
            reflected.normalize()
        } else {
            sample_cosine_hemisphere(n, u1, u2).0
        };

        if n.dot(dir) <= 0.0 {
            return None;
        }

        let pdf = self.pdf(n, v, dir);
        if pdf <= 1e-8 || !pdf.is_finite() {
            return None;
        }

        let brdf = self.eval_brdf(n, v, dir);
        Some(BrdfSample { dir, brdf, pdf })
    }
}

// ---------------------------------------------------------------------------
// Lights (`PtLight`)
// ---------------------------------------------------------------------------

/// Direct light sample returned by [`PtLight::sample`].
#[derive(Clone, Copy, Debug)]
pub struct LightSample {
    /// Unit direction from shading point toward the sampled light point.
    pub dir: Vec3,
    /// Distance from shading point to the light (`f32::INFINITY` for directional lights).
    pub distance: f32,
    /// Incident radiance from the light (for delta lights, already divided by `dist^2`).
    pub radiance: Vec3,
    /// Solid-angle PDF of sampling `dir` (`1.0` for delta lights).
    pub pdf_solid_angle: f32,
    /// True for singular delta lights (point / directional) where BRDF sampling has 0 hit chance.
    pub is_delta: bool,
}

/// Ray-light intersection result for area and sphere lights (used for MIS).
#[derive(Clone, Copy, Debug)]
pub struct LightHit {
    pub t: f32,
    pub emission: Vec3,
    /// Solid-angle PDF that NEE would have had when sampling this exact light point.
    pub pdf_solid_angle: f32,
}

/// Path tracer light sources supporting Next-Event Estimation and MIS.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PtLight {
    /// Rectangular area light defined by `corner` and spanning edges `edge_u`, `edge_v`.
    AreaQuad {
        corner: Vec3,
        edge_u: Vec3,
        edge_v: Vec3,
        emission: Vec3,
        two_sided: bool,
    },
    /// Spherical area light with cone solid-angle importance sampling.
    Sphere {
        center: Vec3,
        radius: f32,
        emission: Vec3,
    },
    /// Delta point light with inverse-square falloff.
    Point { position: Vec3, intensity: Vec3 },
    /// Delta infinite directional light.
    Directional {
        /// Unit direction pointing *toward* the light source.
        direction: Vec3,
        radiance: Vec3,
    },
}

impl PtLight {
    /// Sample a point/direction on the light from `hit_pos` for Next-Event Estimation.
    pub fn sample(&self, hit_pos: Vec3, u1: f32, u2: f32) -> Option<LightSample> {
        match *self {
            PtLight::AreaQuad {
                corner,
                edge_u,
                edge_v,
                emission,
                two_sided,
            } => {
                let cross = edge_u.cross(edge_v);
                let area = cross.length();
                if area <= 1e-12 {
                    return None;
                }
                let light_n = cross / area;
                let p = corner + edge_u * u1 + edge_v * u2;
                let to_light = p - hit_pos;
                let dist_sq = to_light.length_squared();
                if dist_sq <= 1e-12 {
                    return None;
                }
                let dist = dist_sq.sqrt();
                let dir = to_light / dist;
                let cos_raw = (-dir).dot(light_n);
                let cos_light = if two_sided { cos_raw.abs() } else { cos_raw };
                if cos_light <= 1e-6 {
                    return None;
                }
                let pdf_solid_angle = dist_sq / (area * cos_light);
                Some(LightSample {
                    dir,
                    distance: dist,
                    radiance: emission,
                    pdf_solid_angle,
                    is_delta: false,
                })
            }
            PtLight::Sphere {
                center,
                radius,
                emission,
            } => {
                if radius <= 1e-6 {
                    return None;
                }
                let to_center = center - hit_pos;
                let dist_sq = to_center.length_squared();
                let r2 = radius * radius;
                if dist_sq <= r2 * 1.0001 {
                    return None;
                }
                let sin_theta_max_sq = (r2 / dist_sq).min(1.0);
                let cos_theta_max = (1.0 - sin_theta_max_sq).max(0.0).sqrt();
                let one_minus_cos = (1.0 - cos_theta_max).max(1e-7);

                let cos_theta = 1.0 - u1 * one_minus_cos;
                let sin_theta = (1.0 - cos_theta * cos_theta).max(0.0).sqrt();
                let phi = 2.0 * PI * u2;

                let w = to_center / dist_sq.sqrt();
                let (t, b) = build_onb(w);
                let dir =
                    (t * (sin_theta * phi.cos()) + b * (sin_theta * phi.sin()) + w * cos_theta)
                        .normalize();

                let t_hit = ray_sphere_t(Ray::new(hit_pos, dir), center, radius, 0.0, f32::INFINITY)?;
                let pdf_solid_angle = 1.0 / (2.0 * PI * one_minus_cos);
                Some(LightSample {
                    dir,
                    distance: t_hit,
                    radiance: emission,
                    pdf_solid_angle,
                    is_delta: false,
                })
            }
            PtLight::Point {
                position,
                intensity,
            } => {
                let to_light = position - hit_pos;
                let dist_sq = to_light.length_squared().max(1e-6);
                let dist = dist_sq.sqrt();
                Some(LightSample {
                    dir: to_light / dist,
                    distance: dist,
                    radiance: intensity / dist_sq,
                    pdf_solid_angle: 1.0,
                    is_delta: true,
                })
            }
            PtLight::Directional {
                direction,
                radiance,
            } => {
                let dir = direction.normalize();
                if dir.length_squared() < 0.5 {
                    return None;
                }
                Some(LightSample {
                    dir,
                    distance: f32::INFINITY,
                    radiance,
                    pdf_solid_angle: 1.0,
                    is_delta: true,
                })
            }
        }
    }

    /// Intersect a ray against an area or sphere light and return its solid-angle PDF for MIS.
    pub fn intersect(&self, ray: Ray, t_min: f32, t_max: f32) -> Option<LightHit> {
        match *self {
            PtLight::AreaQuad {
                corner,
                edge_u,
                edge_v,
                emission,
                two_sided,
            } => {
                let cross = edge_u.cross(edge_v);
                let area = cross.length();
                if area <= 1e-12 {
                    return None;
                }
                let light_n = cross / area;
                let denom = ray.dir.dot(light_n);
                if denom.abs() <= 1e-7 {
                    return None;
                }
                let cos_raw = -denom;
                let cos_light = if two_sided { cos_raw.abs() } else { cos_raw };
                if cos_light <= 1e-6 {
                    return None;
                }
                let t = (corner - ray.origin).dot(light_n) / denom;
                if t < t_min || t > t_max {
                    return None;
                }
                let p = ray.point_at(t) - corner;
                // Solve p = s * edge_u + v * edge_v via 2x2 Gram matrix.
                let uu = edge_u.dot(edge_u);
                let uv = edge_u.dot(edge_v);
                let vv = edge_v.dot(edge_v);
                let det = uu * vv - uv * uv;
                if det.abs() <= 1e-12 {
                    return None;
                }
                let pu = p.dot(edge_u);
                let pv = p.dot(edge_v);
                let s = (pu * vv - pv * uv) / det;
                let v = (uu * pv - uv * pu) / det;
                if !(0.0..=1.0).contains(&s) || !(0.0..=1.0).contains(&v) {
                    return None;
                }
                let pdf_solid_angle = (t * t) / (area * cos_light);
                Some(LightHit {
                    t,
                    emission,
                    pdf_solid_angle,
                })
            }
            PtLight::Sphere {
                center,
                radius,
                emission,
            } => {
                if radius <= 1e-6 {
                    return None;
                }
                let t = ray_sphere_t(ray, center, radius, t_min, t_max)?;
                let dist_sq = (center - ray.origin).length_squared();
                let r2 = radius * radius;
                let pdf_solid_angle = if dist_sq <= r2 * 1.0001 {
                    1.0 / (4.0 * PI)
                } else {
                    let sin_theta_max_sq = (r2 / dist_sq).min(1.0);
                    let cos_theta_max = (1.0 - sin_theta_max_sq).max(0.0).sqrt();
                    let one_minus_cos = (1.0 - cos_theta_max).max(1e-7);
                    1.0 / (2.0 * PI * one_minus_cos)
                };
                Some(LightHit {
                    t,
                    emission,
                    pdf_solid_angle,
                })
            }
            PtLight::Point { .. } | PtLight::Directional { .. } => None,
        }
    }
}

#[inline]
fn ray_sphere_t(ray: Ray, center: Vec3, radius: f32, t_min: f32, t_max: f32) -> Option<f32> {
    let oc = ray.origin - center;
    let b = oc.dot(ray.dir);
    let c = oc.dot(oc) - radius * radius;
    let disc = b * b - c;
    if disc < 0.0 {
        return None;
    }
    let sqrt_d = disc.sqrt();
    let t0 = -b - sqrt_d;
    if t0 >= t_min && t0 <= t_max {
        return Some(t0);
    }
    let t1 = -b + sqrt_d;
    if t1 >= t_min && t1 <= t_max {
        return Some(t1);
    }
    None
}

// ---------------------------------------------------------------------------
// Environment & Scene (`PtEnvironment`, `PtScene`)
// ---------------------------------------------------------------------------

/// Background environment radiance evaluated when a ray escapes the scene.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PtEnvironment {
    /// Constant uniform radiance in all directions (ideal for white furnace tests).
    Constant(Vec3),
    /// Simple Y-up gradient sky dome.
    Sky {
        zenith: Vec3,
        horizon: Vec3,
        ground: Vec3,
    },
}

impl Default for PtEnvironment {
    fn default() -> Self {
        Self::Constant(Vec3::ZERO)
    }
}

impl PtEnvironment {
    #[inline]
    pub fn evaluate(&self, dir: Vec3) -> Vec3 {
        match *self {
            PtEnvironment::Constant(c) => c,
            PtEnvironment::Sky {
                zenith,
                horizon,
                ground,
            } => {
                let y = dir.y.clamp(-1.0, 1.0);
                if y >= 0.0 {
                    horizon.lerp(zenith, y.sqrt())
                } else {
                    horizon.lerp(ground, (-y).sqrt())
                }
            }
        }
    }
}

/// Ray-traceable path tracer scene backed by Polyamour's SAH [`Bvh`].
#[derive(Clone, Debug)]
pub struct PtScene {
    bvh: Bvh,
    materials: Vec<PtMaterial>,
    tri_materials: Vec<usize>,
    lights: Vec<PtLight>,
    environment: PtEnvironment,
}

impl PtScene {
    /// Create a scene builder.
    pub fn builder() -> PtSceneBuilder {
        PtSceneBuilder::new()
    }

    #[inline]
    pub fn bvh(&self) -> &Bvh {
        &self.bvh
    }

    #[inline]
    pub fn materials(&self) -> &[PtMaterial] {
        &self.materials
    }

    #[inline]
    pub fn lights(&self) -> &[PtLight] {
        &self.lights
    }

    #[inline]
    pub fn environment(&self) -> PtEnvironment {
        self.environment
    }

    /// Closest BVH triangle hit along `ray` in `[t_min, t_max]`.
    #[inline]
    pub fn trace(&self, ray: Ray, t_min: f32, t_max: f32) -> Option<RayHit> {
        self.bvh.raycast(ray, t_min, t_max)
    }

    /// Shadow occlusion test against scene geometry.
    #[inline]
    pub fn occluded(&self, ray: Ray, t_min: f32, t_max: f32) -> bool {
        self.bvh.raycast(ray, t_min, t_max).is_some()
    }

    /// Closest area/sphere light intersection along `ray` in `[t_min, t_max]`.
    pub fn intersect_lights(&self, ray: Ray, t_min: f32, t_max: f32) -> Option<(usize, LightHit)> {
        let mut best_t = t_max;
        let mut best: Option<(usize, LightHit)> = None;
        for (i, light) in self.lights.iter().enumerate() {
            if let Some(hit) = light.intersect(ray, t_min, best_t) {
                best_t = hit.t;
                best = Some((i, hit));
            }
        }
        best
    }

    #[inline]
    pub fn material_for_hit(&self, hit: &RayHit) -> PtMaterial {
        let mat_idx = self.tri_materials.get(hit.tri_index).copied().unwrap_or(0);
        self.materials.get(mat_idx).copied().unwrap_or_default()
    }
}

/// Builder for assembling triangles, meshes, materials, lights, and environment into a [`PtScene`].
#[derive(Clone, Debug, Default)]
pub struct PtSceneBuilder {
    triangles: Vec<BvhTriangle>,
    materials: Vec<PtMaterial>,
    tri_materials: Vec<usize>,
    lights: Vec<PtLight>,
    environment: PtEnvironment,
}

impl PtSceneBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_material(&mut self, mat: PtMaterial) -> usize {
        let idx = self.materials.len();
        self.materials.push(mat);
        idx
    }

    pub fn add_triangle(&mut self, v0: Vec3, v1: Vec3, v2: Vec3, material_id: usize) {
        let prim_id = self.triangles.len() as u32;
        self.triangles
            .push(BvhTriangle::new(v0, v1, v2, material_id as u32, prim_id));
        self.tri_materials.push(material_id);
    }

    /// Add a planar quad `(v0, v1, v2, v3)` split into two triangles.
    pub fn add_quad(&mut self, v0: Vec3, v1: Vec3, v2: Vec3, v3: Vec3, material_id: usize) {
        self.add_triangle(v0, v1, v2, material_id);
        self.add_triangle(v0, v2, v3, material_id);
    }

    /// Add a transformed `sex_3d::Mesh` with the given `material_id`.
    pub fn add_mesh(&mut self, mesh: &Mesh, transform: &Mat4, material_id: usize) {
        let tris = triangles_from_mesh(mesh, transform, material_id as u32);
        self.tri_materials
            .resize(self.tri_materials.len() + tris.len(), material_id);
        self.triangles.extend(tris);
    }

    pub fn add_light(&mut self, light: PtLight) {
        self.lights.push(light);
    }

    pub fn set_environment(&mut self, env: PtEnvironment) {
        self.environment = env;
    }

    pub fn build(self) -> PtScene {
        let bvh = Bvh::build(self.triangles);
        PtScene {
            bvh,
            materials: self.materials,
            tri_materials: self.tri_materials,
            lights: self.lights,
            environment: self.environment,
        }
    }
}

// ---------------------------------------------------------------------------
// Camera (`PtCamera`)
// ---------------------------------------------------------------------------

/// Pinhole perspective camera for generating primary path-traced rays.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PtCamera {
    pub position: Vec3,
    pub forward: Vec3,
    pub right: Vec3,
    pub up: Vec3,
    pub half_width: f32,
    pub half_height: f32,
}

impl PtCamera {
    /// Construct a pinhole camera looking from `position` toward `look_at`.
    pub fn look_at(position: Vec3, look_at: Vec3, world_up: Vec3, fov_y_rad: f32, aspect: f32) -> Self {
        let forward = (look_at - position).normalize();
        let right = forward.cross(world_up).normalize();
        let up = right.cross(forward).normalize();
        let half_height = (fov_y_rad * 0.5).tan();
        let half_width = half_height * aspect;
        Self {
            position,
            forward,
            right,
            up,
            half_width,
            half_height,
        }
    }

    /// Generate a primary ray through pixel `(px, py)` with sub-pixel jitter `(jx, jy)` in `[0, 1)`.
    #[inline]
    pub fn generate_ray(
        &self,
        px: u32,
        py: u32,
        width: u32,
        height: u32,
        jx: f32,
        jy: f32,
    ) -> Ray {
        let u = ((px as f32) + jx) / (width.max(1) as f32);
        let v = ((py as f32) + jy) / (height.max(1) as f32);
        let ndc_x = 2.0 * u - 1.0;
        let ndc_y = 1.0 - 2.0 * v; // y=0 is top of image
        let dir = (self.forward + self.right * (ndc_x * self.half_width)
            + self.up * (ndc_y * self.half_height))
            .normalize();
        Ray::new(self.position, dir)
    }
}

// ---------------------------------------------------------------------------
// G-Buffer & Progressive Accumulator (`PtGBuffer`, `PtAccumulator`)
// ---------------------------------------------------------------------------

/// Auxiliary G-buffer populated from primary hits for edge-avoiding denoising.
#[derive(Clone, Debug)]
pub struct PtGBuffer {
    pub width: usize,
    pub height: usize,
    /// First-hit surface albedo (linear RGB).
    pub albedo: Vec<Vec3>,
    /// First-hit world-space shading normal (zero for background).
    pub normal: Vec<Vec3>,
    /// First-hit linear ray distance (`f32::INFINITY` for background).
    pub depth: Vec<f32>,
}

impl PtGBuffer {
    pub fn new(width: usize, height: usize) -> Self {
        let n = width * height;
        Self {
            width,
            height,
            albedo: vec![Vec3::ZERO; n],
            normal: vec![Vec3::ZERO; n],
            depth: vec![f32::INFINITY; n],
        }
    }

    pub fn reset(&mut self) {
        self.albedo.fill(Vec3::ZERO);
        self.normal.fill(Vec3::ZERO);
        self.depth.fill(f32::INFINITY);
    }
}

/// Progressive running-mean radiance, Welford luminance variance, and G-buffer accumulator.
#[derive(Clone, Debug)]
pub struct PtAccumulator {
    pub width: usize,
    pub height: usize,
    pub sample_count: u32,
    /// Running mean linear RGB radiance per pixel.
    pub color_mean: Vec<Vec3>,
    /// Welford's online luminance mean per pixel.
    lum_mean: Vec<f32>,
    /// Welford's online sum of squared luminance deviations (`M2`) per pixel.
    lum_m2: Vec<f32>,
    /// First-hit G-buffer for À-Trous denoising.
    pub gbuffer: PtGBuffer,
}

impl PtAccumulator {
    pub fn new(width: usize, height: usize) -> Self {
        let n = width * height;
        Self {
            width,
            height,
            sample_count: 0,
            color_mean: vec![Vec3::ZERO; n],
            lum_mean: vec![0.0; n],
            lum_m2: vec![0.0; n],
            gbuffer: PtGBuffer::new(width, height),
        }
    }

    pub fn reset(&mut self) {
        self.sample_count = 0;
        self.color_mean.fill(Vec3::ZERO);
        self.lum_mean.fill(0.0);
        self.lum_m2.fill(0.0);
        self.gbuffer.reset();
    }

    /// Incorporate one new sample (at `new_sample_count = sample_count + 1`) into pixel `idx`.
    #[inline]
    pub fn accumulate_pixel(
        &mut self,
        idx: usize,
        new_sample_count: u32,
        radiance: Vec3,
        albedo: Vec3,
        normal: Vec3,
        depth: f32,
    ) {
        let inv_n = 1.0 / (new_sample_count as f32);

        // Running mean for RGB radiance.
        let mean = self.color_mean[idx];
        self.color_mean[idx] = mean + (radiance - mean) * inv_n;

        // Welford's online variance for luminance.
        let lum = luminance(radiance);
        let delta = lum - self.lum_mean[idx];
        let new_lum_mean = self.lum_mean[idx] + delta * inv_n;
        let delta2 = lum - new_lum_mean;
        self.lum_mean[idx] = new_lum_mean;
        self.lum_m2[idx] += delta * delta2;

        // Running average for G-buffer (first sample initializes cleanly).
        if new_sample_count == 1 {
            self.gbuffer.albedo[idx] = albedo;
            self.gbuffer.normal[idx] = normal;
            self.gbuffer.depth[idx] = depth;
        } else {
            let a = self.gbuffer.albedo[idx];
            self.gbuffer.albedo[idx] = a + (albedo - a) * inv_n;

            let n_acc = self.gbuffer.normal[idx] + (normal - self.gbuffer.normal[idx]) * inv_n;
            self.gbuffer.normal[idx] = if n_acc.length_squared() > 1e-8 {
                n_acc.normalize()
            } else {
                Vec3::ZERO
            };

            let prev_d = self.gbuffer.depth[idx];
            if prev_d.is_finite() && depth.is_finite() {
                self.gbuffer.depth[idx] = prev_d + (depth - prev_d) * inv_n;
            } else if depth.is_finite() {
                self.gbuffer.depth[idx] = depth;
            }
        }
    }

    /// Linear RGB running-mean color buffer.
    #[inline]
    pub fn color(&self) -> &[Vec3] {
        &self.color_mean
    }

    /// Per-pixel sample luminance variance (unbiased Bessel-corrected when `sample_count >= 2`).
    pub fn variance(&self) -> Vec<f32> {
        if self.sample_count < 2 {
            return vec![0.0; self.lum_m2.len()];
        }
        let inv = 1.0 / ((self.sample_count - 1) as f32);
        self.lum_m2.iter().map(|&m2| (m2 * inv).max(0.0)).collect()
    }

    /// ACES Filmic tone-mapped and sRGB-encoded `0x00RRGGBB` framebuffer.
    pub fn to_srgb_u32(&self, exposure: f32) -> Vec<u32> {
        self.color_mean
            .iter()
            .map(|c| srgb_to_u32(tonemap_and_encode_srgb(c.to_array(), exposure)))
            .collect()
    }
}

// ---------------------------------------------------------------------------
// Path Tracer Core (`PtConfig`, `TraceSample`, `PathTracer`)
// ---------------------------------------------------------------------------

/// Configuration parameters for [`PathTracer`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PtConfig {
    /// Maximum number of scattering bounces (0 = direct emission + primary NEE only).
    pub max_bounces: u32,
    /// Bounce depth at which Russian Roulette path termination begins.
    pub rr_start_bounce: u32,
    /// Maximum survival probability for Russian Roulette (clamped to `(0, 1)`).
    pub rr_max_prob: f32,
    /// Maximum per-sample luminance for firefly clamping (`<= 0.0` disables clamping).
    pub firefly_clamp: f32,
    /// Base deterministic seed for per-pixel PCG32 streams.
    pub seed: u64,
    /// Use Cranley-Patterson rotated Halton (bases 2, 3) sub-pixel jitter.
    pub use_halton_jitter: bool,
}

impl Default for PtConfig {
    fn default() -> Self {
        Self {
            max_bounces: 8,
            rr_start_bounce: 3,
            rr_max_prob: 0.95,
            firefly_clamp: 10.0,
            seed: 0x5E50_C7C1_E500_0001,
            use_halton_jitter: true,
        }
    }
}

/// Output of tracing a single primary ray through a [`PtScene`].
#[derive(Clone, Copy, Debug)]
pub struct TraceSample {
    pub radiance: Vec3,
    pub albedo: Vec3,
    pub normal: Vec3,
    pub depth: f32,
}

/// Cycles-style progressive Monte Carlo path tracer.
#[derive(Clone, Debug)]
pub struct PathTracer {
    pub config: PtConfig,
}

impl Default for PathTracer {
    fn default() -> Self {
        Self::new(PtConfig::default())
    }
}

impl PathTracer {
    pub fn new(config: PtConfig) -> Self {
        Self { config }
    }

    /// Trace a single path starting from `primary_ray`, returning linear radiance and first-hit G-buffer data.
    pub fn trace_ray(&self, scene: &PtScene, primary_ray: Ray, rng: &mut Pcg32) -> TraceSample {
        let mut ray = primary_ray;
        let mut throughput = Vec3::ONE;
        let mut radiance = Vec3::ZERO;
        let mut prev_brdf_pdf = 0.0f32;

        let mut g_albedo = Vec3::ZERO;
        let mut g_normal = Vec3::ZERO;
        let mut g_depth = f32::INFINITY;

        let num_lights = scene.lights.len();
        let light_pick_pdf = if num_lights > 0 {
            1.0 / (num_lights as f32)
        } else {
            0.0
        };

        for bounce in 0..=self.config.max_bounces {
            let geom_hit = scene.trace(ray, RAY_OFFSET, f32::INFINITY);
            let max_light_t = geom_hit.map_or(f32::INFINITY, |h| h.t);
            let light_hit = scene.intersect_lights(ray, RAY_OFFSET, max_light_t);

            // Ray hit an area/sphere light before any geometry.
            if let Some((_, lhit)) = light_hit {
                if bounce == 0 {
                    g_albedo = lhit.emission;
                    g_normal = -ray.dir;
                    g_depth = lhit.t;
                    radiance += throughput.mul_elem(lhit.emission);
                } else {
                    let pdf_light = light_pick_pdf * lhit.pdf_solid_angle;
                    let w_brdf = mis_power_heuristic(prev_brdf_pdf, pdf_light);
                    radiance += throughput.mul_elem(lhit.emission) * w_brdf;
                }
                break;
            }

            let Some(hit) = geom_hit else {
                // Escaped to environment.
                let env = scene.environment.evaluate(ray.dir);
                if bounce == 0 {
                    g_albedo = env;
                }
                radiance += throughput.mul_elem(env);
                break;
            };

            let mat = scene.material_for_hit(&hit);
            let v = -ray.dir;
            // Orient geometric normal into the hemisphere of the incoming ray.
            let n = if hit.normal.dot(v) >= 0.0 {
                hit.normal
            } else {
                -hit.normal
            };

            if bounce == 0 {
                g_albedo = mat.base_color;
                g_normal = n;
                g_depth = hit.t;
            }

            // Self-emission on mesh geometry.
            if mat.emission.max_elem() > 0.0 {
                radiance += throughput.mul_elem(mat.emission);
            }

            let hit_origin = hit.position + n * RAY_OFFSET;

            // Next-Event Estimation (direct light sampling with MIS).
            if num_lights > 0 {
                let light_idx = (rng.next_u32() as usize) % num_lights;
                let (u1, u2) = rng.next_f32_2();
                if let Some(ls) = scene.lights[light_idx].sample(hit_origin, u1, u2) {
                    let n_dot_l = n.dot(ls.dir);
                    if n_dot_l > 0.0 && ls.pdf_solid_angle > 1e-8 {
                        let shadow_t_max = if ls.distance.is_finite() {
                            (ls.distance - SHADOW_EPS).max(0.0)
                        } else {
                            f32::INFINITY
                        };
                        let shadow_ray = Ray::new(hit_origin, ls.dir);
                        if !scene.occluded(shadow_ray, 0.0, shadow_t_max) {
                            let brdf = mat.eval_brdf(n, v, ls.dir);
                            let pdf_light = light_pick_pdf * ls.pdf_solid_angle;
                            // Delta lights can't be hit by BSDF sampling, and at the last
                            // bounce no BSDF continuation is traced: NEE takes full weight.
                            let mis_w = if ls.is_delta || bounce == self.config.max_bounces {
                                1.0
                            } else {
                                let pdf_brdf = mat.pdf(n, v, ls.dir);
                                mis_power_heuristic(pdf_light, pdf_brdf)
                            };
                            let contrib = throughput
                                .mul_elem(brdf)
                                .mul_elem(ls.radiance)
                                * (n_dot_l * mis_w / pdf_light);
                            radiance += contrib;
                        }
                    }
                }
            }

            if bounce == self.config.max_bounces {
                break;
            }

            // Indirect bounce: importance-sample BSDF.
            let Some(bsdf) = mat.sample_brdf(n, v, rng) else {
                break;
            };
            let n_dot_l = n.dot(bsdf.dir);
            if n_dot_l <= 0.0 || bsdf.pdf <= 1e-8 {
                break;
            }

            throughput = throughput.mul_elem(bsdf.brdf) * (n_dot_l / bsdf.pdf);
            prev_brdf_pdf = bsdf.pdf;

            // Russian Roulette path termination.
            if bounce >= self.config.rr_start_bounce {
                let survive = throughput
                    .max_elem()
                    .clamp(0.0, self.config.rr_max_prob.clamp(0.05, 0.99));
                if survive <= 1e-6 || rng.next_f32() >= survive {
                    break;
                }
                throughput = throughput / survive;
            }

            ray = Ray::new(hit_origin, bsdf.dir);
        }

        let clamped = clamp_firefly(radiance, self.config.firefly_clamp);
        TraceSample {
            radiance: clamped,
            albedo: g_albedo,
            normal: g_normal,
            depth: g_depth,
        }
    }

    /// Render one progressive pass (1 sample per pixel) and accumulate into `accum`.
    pub fn render_pass(&self, scene: &PtScene, camera: &PtCamera, accum: &mut PtAccumulator) {
        let w = accum.width;
        let h = accum.height;
        if w == 0 || h == 0 {
            return;
        }
        let sample_idx = accum.sample_count;
        let new_sample_count = sample_idx.saturating_add(1);

        for y in 0..h {
            for x in 0..w {
                let mut rng =
                    Pcg32::seed_for_pixel(self.config.seed, x as u32, y as u32, sample_idx);

                let (jx, jy) = if self.config.use_halton_jitter {
                    // Per-pixel deterministic Cranley-Patterson rotation (independent of sample_idx).
                    let mut rot_rng =
                        Pcg32::seed_for_pixel(self.config.seed ^ 0xA5A5_5A5A, x as u32, y as u32, 0);
                    let (rx, ry) = rot_rng.next_f32_2();
                    halton_2d_shifted(sample_idx, rx, ry)
                } else {
                    rng.next_f32_2()
                };

                let ray = camera.generate_ray(x as u32, y as u32, w as u32, h as u32, jx, jy);
                let sample = self.trace_ray(scene, ray, &mut rng);
                let idx = y * w + x;
                accum.accumulate_pixel(
                    idx,
                    new_sample_count,
                    sample.radiance,
                    sample.albedo,
                    sample.normal,
                    sample.depth,
                );
            }
        }
        accum.sample_count = new_sample_count;
    }

    /// Render `samples` progressive passes into `accum`.
    pub fn render_samples(
        &self,
        scene: &PtScene,
        camera: &PtCamera,
        accum: &mut PtAccumulator,
        samples: u32,
    ) {
        for _ in 0..samples {
            self.render_pass(scene, camera, accum);
        }
    }
}

// ---------------------------------------------------------------------------
// Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn build_cornell_box_scene() -> (PtScene, PtCamera) {
        let mut b = PtScene::builder();
        let white = b.add_material(PtMaterial::lambertian(Vec3::new(0.75, 0.75, 0.75)));
        let red = b.add_material(PtMaterial::lambertian(Vec3::new(0.75, 0.15, 0.12)));
        let green = b.add_material(PtMaterial::lambertian(Vec3::new(0.12, 0.75, 0.15)));
        let metal = b.add_material(PtMaterial::metal(Vec3::new(0.9, 0.85, 0.7), 0.25));

        // Floor (y = 0)
        b.add_quad(
            Vec3::new(-1.0, 0.0, -1.0),
            Vec3::new(1.0, 0.0, -1.0),
            Vec3::new(1.0, 0.0, 1.0),
            Vec3::new(-1.0, 0.0, 1.0),
            white,
        );
        // Ceiling (y = 2)
        b.add_quad(
            Vec3::new(-1.0, 2.0, 1.0),
            Vec3::new(1.0, 2.0, 1.0),
            Vec3::new(1.0, 2.0, -1.0),
            Vec3::new(-1.0, 2.0, -1.0),
            white,
        );
        // Back wall (z = -1)
        b.add_quad(
            Vec3::new(-1.0, 0.0, -1.0),
            Vec3::new(-1.0, 2.0, -1.0),
            Vec3::new(1.0, 2.0, -1.0),
            Vec3::new(1.0, 0.0, -1.0),
            white,
        );
        // Left wall (x = -1, red)
        b.add_quad(
            Vec3::new(-1.0, 0.0, 1.0),
            Vec3::new(-1.0, 2.0, 1.0),
            Vec3::new(-1.0, 2.0, -1.0),
            Vec3::new(-1.0, 0.0, -1.0),
            red,
        );
        // Right wall (x = 1, green)
        b.add_quad(
            Vec3::new(1.0, 0.0, -1.0),
            Vec3::new(1.0, 2.0, -1.0),
            Vec3::new(1.0, 2.0, 1.0),
            Vec3::new(1.0, 0.0, 1.0),
            green,
        );
        // Glossy metallic block in the center
        b.add_quad(
            Vec3::new(-0.35, 0.0, 0.2),
            Vec3::new(0.35, 0.0, 0.2),
            Vec3::new(0.35, 0.7, 0.2),
            Vec3::new(-0.35, 0.7, 0.2),
            metal,
        );

        // Overhead area light
        b.add_light(PtLight::AreaQuad {
            corner: Vec3::new(-0.35, 1.98, -0.35),
            edge_u: Vec3::new(0.7, 0.0, 0.0),
            edge_v: Vec3::new(0.0, 0.0, 0.7),
            emission: Vec3::splat(12.0),
            two_sided: true,
        });

        let camera = PtCamera::look_at(
            Vec3::new(0.0, 1.0, 2.8),
            Vec3::new(0.0, 1.0, 0.0),
            Vec3::Y,
            45.0_f32.to_radians(),
            1.0,
        );
        (b.build(), camera)
    }

    #[test]
    fn mis_power_heuristic_weights_sum_to_unity() {
        let pairs = [
            (0.001, 0.001),
            (1.0, 1.0),
            (0.25, 3.75),
            (1e-5, 1e2),
            (1e4, 0.5),
            (42.0, 0.0),
            (0.0, 7.5),
        ];
        for (pa, pb) in pairs {
            let wa = mis_power_heuristic(pa, pb);
            let wb = mis_power_heuristic(pb, pa);
            assert!(
                (wa + wb - 1.0).abs() < 1e-6,
                "MIS weights must sum to 1.0 for ({pa}, {pb}): wa={wa}, wb={wb}"
            );
            assert!((0.0..=1.0).contains(&wa));
            assert!((0.0..=1.0).contains(&wb));
        }
        assert_eq!(mis_power_heuristic(0.0, 0.0), 0.0);
        // Equal PDFs yield 0.5 each.
        assert!((mis_power_heuristic(2.5, 2.5) - 0.5).abs() < 1e-6);
        // Power heuristic (beta=2) favors the dominant PDF more strongly than balance heuristic.
        let wa = mis_power_heuristic(2.0, 1.0);
        assert!((wa - 0.8).abs() < 1e-6, "expected 4/(4+1)=0.8, got {wa}");
    }

    #[test]
    fn white_furnace_energy_conservation() {
        // Place a single large quad inside a uniform white environment (L_env = 1.0).
        // 1) Pure Lambertian white (albedo = 1.0) must integrate to 1.0 (zero energy gain/loss).
        // 2) Dielectric and metallic GGX materials must strictly conserve energy (<= 1.0 + MC noise).
        let cases = [
            ("lambertian_white", PtMaterial::lambertian(Vec3::ONE), 0.96, 1.04),
            ("lambertian_half", PtMaterial::lambertian(Vec3::splat(0.5)), 0.47, 0.53),
            ("dielectric_rough", PtMaterial::dielectric(Vec3::ONE, 0.6), 0.80, 1.03),
            ("metal_smooth", PtMaterial::metal(Vec3::ONE, 0.15), 0.85, 1.03),
            ("metal_rough", PtMaterial::metal(Vec3::ONE, 0.8), 0.55, 1.03),
        ];

        for (label, mat, lo, hi) in cases {
            let mut b = PtScene::builder();
            let mid = b.add_material(mat);
            b.add_quad(
                Vec3::new(-10.0, 0.0, -10.0),
                Vec3::new(10.0, 0.0, -10.0),
                Vec3::new(10.0, 0.0, 10.0),
                Vec3::new(-10.0, 0.0, 10.0),
                mid,
            );
            b.set_environment(PtEnvironment::Constant(Vec3::ONE));
            let scene = b.build();

            let pt = PathTracer::new(PtConfig {
                max_bounces: 2,
                rr_start_bounce: 8,
                firefly_clamp: 0.0,
                ..Default::default()
            });

            // Primary ray hitting the plane at a 30-degree angle from normal.
            let ray = Ray::new(
                Vec3::new(0.0, 1.0, 0.5),
                Vec3::new(0.0, -1.0, -0.5).normalize(),
            );
            let mut rng = Pcg32::new(0x1234_5678, 99);
            let n_samples = 2048;
            let mut sum = Vec3::ZERO;
            for _ in 0..n_samples {
                let s = pt.trace_ray(&scene, ray, &mut rng);
                sum += s.radiance;
            }
            let mean = sum / (n_samples as f32);
            assert!(
                mean.x >= lo && mean.x <= hi && mean.y >= lo && mean.y <= hi && mean.z >= lo && mean.z <= hi,
                "furnace test '{label}' failed: mean={mean:?}, expected in [{lo}, {hi}]"
            );
        }
    }

    #[test]
    fn last_bounce_direct_light_is_not_darkened_by_mis() {
        // A white plane under a large area light, nothing else: direct light alone, so
        // max_bounces 0 and 1 must agree.
        let mut b = PtScene::builder();
        let mid = b.add_material(PtMaterial::lambertian(Vec3::ONE));
        b.add_quad(
            Vec3::new(-10.0, 0.0, -10.0),
            Vec3::new(10.0, 0.0, -10.0),
            Vec3::new(10.0, 0.0, 10.0),
            Vec3::new(-10.0, 0.0, 10.0),
            mid,
        );
        b.add_light(PtLight::AreaQuad {
            corner: Vec3::new(-5.0, 2.0, -5.0),
            edge_u: Vec3::new(10.0, 0.0, 0.0),
            edge_v: Vec3::new(0.0, 0.0, 10.0),
            emission: Vec3::ONE,
            two_sided: true,
        });
        b.set_environment(PtEnvironment::Constant(Vec3::ZERO));
        let scene = b.build();
        let ray = Ray::new(Vec3::new(0.0, 1.0, 0.5), Vec3::new(0.0, -1.0, -0.5).normalize());
        let mean = |max_bounces: u32| {
            let pt = PathTracer::new(PtConfig {
                max_bounces,
                rr_start_bounce: 8,
                firefly_clamp: 0.0,
                ..Default::default()
            });
            let mut rng = Pcg32::new(0x5eed, 7);
            let n = 4096;
            let mut sum = 0.0;
            for _ in 0..n {
                sum += pt.trace_ray(&scene, ray, &mut rng).radiance.x;
            }
            sum / n as f32
        };
        let (m0, m1) = (mean(0), mean(1));
        assert!(m1 > 0.1, "direct light expected, got {m1}");
        assert!((m0 - m1).abs() < 0.1 * m1, "max_bounces 0 gave {m0}, 1 gave {m1}");
    }

    #[test]
    fn progressive_accumulation_reduces_variance_across_samples() {
        let (scene, camera) = build_cornell_box_scene();
        let pt = PathTracer::new(PtConfig {
            max_bounces: 4,
            rr_start_bounce: 2,
            firefly_clamp: 20.0,
            ..Default::default()
        });

        let w = 8;
        let h = 8;

        // Compute a high-sample reference image (64 spp).
        let mut ref_accum = PtAccumulator::new(w, h);
        pt.render_samples(&scene, &camera, &mut ref_accum, 64);

        // Compare MSE at 2 spp vs 16 spp against reference.
        let mut low_accum = PtAccumulator::new(w, h);
        pt.render_samples(&scene, &camera, &mut low_accum, 2);

        let mut mid_accum = PtAccumulator::new(w, h);
        pt.render_samples(&scene, &camera, &mut mid_accum, 16);

        let mse = |a: &[Vec3], b: &[Vec3]| -> f32 {
            let sum: f32 = a
                .iter()
                .zip(b.iter())
                .map(|(x, y)| (*x - *y).length_squared())
                .sum();
            sum / (a.len() as f32)
        };

        let mse_2 = mse(low_accum.color(), ref_accum.color());
        let mse_16 = mse(mid_accum.color(), ref_accum.color());
        assert!(
            mse_16 < mse_2 * 0.5,
            "expected progressive 16 spp MSE ({mse_16}) to be well below 2 spp MSE ({mse_2})"
        );
        assert_eq!(mid_accum.sample_count, 16);

        // Verify G-buffer populated with finite depth and unit normals on geometry.
        let center_idx = (h / 2) * w + (w / 2);
        assert!(mid_accum.gbuffer.depth[center_idx].is_finite());
        assert!(mid_accum.gbuffer.normal[center_idx].length() > 0.9);
    }

    #[test]
    fn firefly_clamping_preserves_hue_and_caps_luminance() {
        let spike = Vec3::new(100.0, 50.0, 25.0);
        let clamped = clamp_firefly(spike, 10.0);
        let lum = luminance(clamped);
        assert!(
            (lum - 10.0).abs() < 1e-4,
            "clamped luminance should be 10.0, got {lum}"
        );
        // Hue ratio R:G:B = 4:2:1 preserved.
        assert!((clamped.x / clamped.y - 2.0).abs() < 1e-4);
        assert!((clamped.y / clamped.z - 2.0).abs() < 1e-4);

        // Below threshold passes through unchanged.
        let normal = Vec3::new(0.4, 0.5, 0.6);
        assert_eq!(clamp_firefly(normal, 10.0), normal);

        // NaN / Inf sanitized to zero.
        assert_eq!(clamp_firefly(Vec3::new(f32::NAN, 1.0, 1.0), 10.0), Vec3::ZERO);
        assert_eq!(
            clamp_firefly(Vec3::new(f32::INFINITY, 1.0, 1.0), 10.0),
            Vec3::ZERO
        );
    }

    #[test]
    fn deterministic_pcg32_and_halton_jitter() {
        let (scene, camera) = build_cornell_box_scene();
        let pt = PathTracer::new(PtConfig {
            max_bounces: 3,
            ..Default::default()
        });
        let mut a1 = PtAccumulator::new(4, 4);
        let mut a2 = PtAccumulator::new(4, 4);
        pt.render_samples(&scene, &camera, &mut a1, 4);
        pt.render_samples(&scene, &camera, &mut a2, 4);
        assert_eq!(a1.color(), a2.color());

        // Halton base-2 sequence: 0.5, 0.25, 0.75, 0.125
        assert!((halton(1, 2) - 0.5).abs() < 1e-6);
        assert!((halton(2, 2) - 0.25).abs() < 1e-6);
        assert!((halton(3, 2) - 0.75).abs() < 1e-6);
        assert!((halton(4, 2) - 0.125).abs() < 1e-6);
    }
}
