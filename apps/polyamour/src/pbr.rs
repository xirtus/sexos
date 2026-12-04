// SPDX-License-Identifier: GPL-3.0-only
//! Physically Based Rendering (Cook-Torrance GGX) and ACES Filmic tone mapping
//! for Polyamour.
//!
//! Pure-Rust, zero-dependency implementation of the metallic-roughness PBR
//! pipeline compatible with Blender Principled BSDF and glTF 2.0:
//! - [`PbrMaterial`]: base color, metallic, roughness, emissive, ambient occlusion.
//! - [`D_GGX`]: Trowbridge-Reitz GGX normal distribution function.
//! - [`G_Smith`] / [`G_SchlickGGX`]: Smith Schlick-GGX geometric shadowing-masking.
//! - [`F_Schlick`] / [`F_Schlick_roughness`]: Fresnel-Schlick reflectance.
//! - [`evaluate_ibl_ambient`]: hemisphere / IBL diffuse + specular ambient approximation.
//! - [`perturb_normal`]: tangent-space normal map perturbation via TBN basis.
//! - [`aces_filmic`] / [`linear_to_srgb`]: ACES Filmic tone mapping and IEC 61966-2-1 sRGB encode.

use std::f32::consts::PI;

/// Minimum perceptual roughness clamp to avoid 0/0 singularities in GGX.
pub const MIN_ROUGHNESS: f32 = 0.04;

/// Dielectric base reflectance at normal incidence (4% for standard IOR 1.5).
pub const DIELECTRIC_F0: [f32; 3] = [0.04, 0.04, 0.04];

/// Metallic-roughness PBR material parameters (linear RGB color space).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PbrMaterial {
    /// Linear-space albedo (dielectric) or specular tint (metallic), in `[0, 1]`.
    pub base_color: [f32; 3],
    /// Metalness factor in `[0, 1]` (`0.0` = dielectric, `1.0` = conductor).
    pub metallic: f32,
    /// Perceptual roughness in `[0, 1]` (`0.0` = mirror-smooth, `1.0` = fully rough).
    pub roughness: f32,
    /// Linear-space emissive radiance added after lighting.
    pub emissive: [f32; 3],
    /// Ambient occlusion multiplier in `[0, 1]` applied to indirect/IBL lighting.
    pub ao: f32,
}

impl Default for PbrMaterial {
    fn default() -> Self {
        Self {
            base_color: [0.8, 0.8, 0.8],
            metallic: 0.0,
            roughness: 0.5,
            emissive: [0.0, 0.0, 0.0],
            ao: 1.0,
        }
    }
}

impl PbrMaterial {
    /// Compute base reflectance `F0` at normal incidence, interpolating between
    /// dielectric `0.04` and `base_color` by `metallic`.
    #[inline]
    pub fn f0(&self) -> [f32; 3] {
        let m = self.metallic.clamp(0.0, 1.0);
        [
            lerp(DIELECTRIC_F0[0], self.base_color[0], m),
            lerp(DIELECTRIC_F0[1], self.base_color[1], m),
            lerp(DIELECTRIC_F0[2], self.base_color[2], m),
        ]
    }
}

/// Directional light source (infinite distance, uniform radiance).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DirectionalLight {
    /// Unit direction pointing *toward* the light source.
    pub direction: [f32; 3],
    /// Linear RGB light color.
    pub color: [f32; 3],
    /// Radiant intensity multiplier.
    pub intensity: f32,
}

/// Point light source with inverse-square attenuation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PointLight {
    pub position: [f32; 3],
    pub color: [f32; 3],
    pub intensity: f32,
}

/// Hemisphere / IBL environment approximation (Y-up).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HemisphereEnv {
    /// Linear RGB sky (upper hemisphere, `+Y`) radiance.
    pub sky_color: [f32; 3],
    /// Linear RGB ground (lower hemisphere, `-Y`) radiance.
    pub ground_color: [f32; 3],
    /// Overall environment intensity multiplier.
    pub intensity: f32,
}

impl Default for HemisphereEnv {
    fn default() -> Self {
        Self {
            sky_color: [0.55, 0.70, 0.95],
            ground_color: [0.18, 0.16, 0.14],
            intensity: 0.35,
        }
    }
}

// ---------------------------------------------------------------------------
// Core Cook-Torrance Microfacet BRDF Terms
// ---------------------------------------------------------------------------

/// Trowbridge-Reitz GGX Normal Distribution Function `D(h)`.
///
/// `n_dot_h` is `dot(N, H)` clamped to `[0, 1]`; `roughness` is perceptual
/// roughness (`alpha = roughness^2`).
#[allow(non_snake_case)]
#[inline]
pub fn D_GGX(n_dot_h: f32, roughness: f32) -> f32 {
    let r = roughness.clamp(MIN_ROUGHNESS, 1.0);
    let a = r * r;
    let a2 = a * a;
    let ndh = n_dot_h.clamp(0.0, 1.0);
    let denom = ndh * ndh * (a2 - 1.0) + 1.0;
    a2 / (PI * denom * denom)
}

/// Schlick-GGX single-direction geometry shadowing/masking term `G1(x)`.
///
/// Uses the Disney/Epic direct-lighting remapping `k = (roughness + 1)^2 / 8`.
#[allow(non_snake_case)]
#[inline]
pub fn G_SchlickGGX(n_dot_x: f32, roughness: f32) -> f32 {
    let r = roughness.clamp(MIN_ROUGHNESS, 1.0) + 1.0;
    let k = (r * r) / 8.0;
    let ndx = n_dot_x.clamp(0.0, 1.0);
    let denom = ndx * (1.0 - k) + k;
    if denom <= 0.0 {
        0.0
    } else {
        ndx / denom
    }
}

/// Smith separable geometry function `G(l, v) = G1(v) * G1(l)`.
#[allow(non_snake_case)]
#[inline]
pub fn G_Smith(n_dot_v: f32, n_dot_l: f32, roughness: f32) -> f32 {
    G_SchlickGGX(n_dot_v, roughness) * G_SchlickGGX(n_dot_l, roughness)
}

/// Fresnel-Schlick reflectance approximation `F(cos_theta, F0)`.
#[allow(non_snake_case)]
#[inline]
pub fn F_Schlick(cos_theta: f32, f0: [f32; 3]) -> [f32; 3] {
    let c = (1.0 - cos_theta.clamp(0.0, 1.0)).powi(5);
    [
        f0[0] + (1.0 - f0[0]) * c,
        f0[1] + (1.0 - f0[1]) * c,
        f0[2] + (1.0 - f0[2]) * c,
    ]
}

/// Roughness-attenuated Fresnel-Schlick for indirect/IBL ambient specular.
#[allow(non_snake_case)]
#[inline]
pub fn F_Schlick_roughness(cos_theta: f32, f0: [f32; 3], roughness: f32) -> [f32; 3] {
    let one_minus_r = 1.0 - roughness.clamp(0.0, 1.0);
    let c = (1.0 - cos_theta.clamp(0.0, 1.0)).powi(5);
    [
        f0[0] + (one_minus_r.max(f0[0]) - f0[0]) * c,
        f0[1] + (one_minus_r.max(f0[1]) - f0[1]) * c,
        f0[2] + (one_minus_r.max(f0[2]) - f0[2]) * c,
    ]
}

// ---------------------------------------------------------------------------
// Direct Lighting & Hemisphere / IBL Ambient Evaluation
// ---------------------------------------------------------------------------

/// Evaluate Cook-Torrance GGX direct lighting contribution for a single light
/// arriving from unit direction `light_dir` with linear RGB `radiance`.
///
/// `normal` and `view_dir` should be unit vectors pointing outward from the
/// surface (toward the viewer for `view_dir`).
pub fn evaluate_direct_light(
    material: &PbrMaterial,
    normal: [f32; 3],
    view_dir: [f32; 3],
    light_dir: [f32; 3],
    radiance: [f32; 3],
) -> [f32; 3] {
    let n = normalize3(normal);
    let v = normalize3(view_dir);
    let l = normalize3(light_dir);

    let n_dot_l = dot3(n, l);
    if n_dot_l <= 0.0 {
        return [0.0, 0.0, 0.0];
    }

    let n_dot_v = dot3(n, v).max(1e-4);
    let h_raw = add3(v, l);
    let h_len_sq = dot3(h_raw, h_raw);
    let h = if h_len_sq > 1e-12 {
        scale3(h_raw, h_len_sq.sqrt().recip())
    } else {
        n
    };

    let n_dot_h = dot3(n, h).max(0.0);
    let h_dot_v = dot3(h, v).max(0.0);

    let roughness = material.roughness.clamp(MIN_ROUGHNESS, 1.0);
    let metallic = material.metallic.clamp(0.0, 1.0);
    let f0 = material.f0();

    let d = D_GGX(n_dot_h, roughness);
    let g = G_Smith(n_dot_v, n_dot_l, roughness);
    let f = F_Schlick(h_dot_v, f0);

    let denom = 4.0 * n_dot_v * n_dot_l + 1e-5;
    let spec_scale = (d * g) / denom;
    let specular = [f[0] * spec_scale, f[1] * spec_scale, f[2] * spec_scale];

    let inv_pi = 1.0 / PI;
    let diffuse = [
        (1.0 - f[0]) * (1.0 - metallic) * material.base_color[0] * inv_pi,
        (1.0 - f[1]) * (1.0 - metallic) * material.base_color[1] * inv_pi,
        (1.0 - f[2]) * (1.0 - metallic) * material.base_color[2] * inv_pi,
    ];

    [
        (diffuse[0] + specular[0]) * radiance[0] * n_dot_l,
        (diffuse[1] + specular[1]) * radiance[1] * n_dot_l,
        (diffuse[2] + specular[2]) * radiance[2] * n_dot_l,
    ]
}

/// Evaluate a [`PointLight`] at surface `world_pos` with inverse-square falloff.
pub fn evaluate_point_light(
    material: &PbrMaterial,
    world_pos: [f32; 3],
    normal: [f32; 3],
    view_dir: [f32; 3],
    light: &PointLight,
) -> [f32; 3] {
    let delta = sub3(light.position, world_pos);
    let dist_sq = dot3(delta, delta).max(1e-6);
    let dist = dist_sq.sqrt();
    let light_dir = scale3(delta, dist.recip());
    let atten = light.intensity / dist_sq;
    let radiance = scale3(light.color, atten);
    evaluate_direct_light(material, normal, view_dir, light_dir, radiance)
}

/// Hemisphere / IBL ambient lighting approximation (diffuse irradiance +
/// roughness-blurred specular reflection), modulated by `material.ao`.
pub fn evaluate_ibl_ambient(
    material: &PbrMaterial,
    normal: [f32; 3],
    view_dir: [f32; 3],
    env: &HemisphereEnv,
) -> [f32; 3] {
    let n = normalize3(normal);
    let v = normalize3(view_dir);
    let n_dot_v = dot3(n, v).max(0.0);

    let roughness = material.roughness.clamp(MIN_ROUGHNESS, 1.0);
    let metallic = material.metallic.clamp(0.0, 1.0);
    let ao = material.ao.clamp(0.0, 1.0);
    let f0 = material.f0();

    let f = F_Schlick_roughness(n_dot_v, f0, roughness);

    // Diffuse hemisphere irradiance along N.y in [-1, 1] -> [0, 1].
    let diff_t = (0.5 * n[1] + 0.5).clamp(0.0, 1.0);
    let irradiance = [
        lerp(env.ground_color[0], env.sky_color[0], diff_t) * env.intensity,
        lerp(env.ground_color[1], env.sky_color[1], diff_t) * env.intensity,
        lerp(env.ground_color[2], env.sky_color[2], diff_t) * env.intensity,
    ];
    let diffuse = [
        (1.0 - f[0]) * (1.0 - metallic) * material.base_color[0] * irradiance[0],
        (1.0 - f[1]) * (1.0 - metallic) * material.base_color[1] * irradiance[1],
        (1.0 - f[2]) * (1.0 - metallic) * material.base_color[2] * irradiance[2],
    ];

    // Reflection vector R = reflect(-V, N) = 2 * dot(N, V) * N - V.
    let refl = sub3(scale3(n, 2.0 * dot3(n, v)), v);
    let refl_t = (0.5 * refl[1] + 0.5).clamp(0.0, 1.0);
    // Rougher surfaces blur the hemisphere reflection toward the 0.5 average.
    let blurred_t = lerp(refl_t, 0.5, roughness * roughness);
    let prefiltered = [
        lerp(env.ground_color[0], env.sky_color[0], blurred_t) * env.intensity,
        lerp(env.ground_color[1], env.sky_color[1], blurred_t) * env.intensity,
        lerp(env.ground_color[2], env.sky_color[2], blurred_t) * env.intensity,
    ];
    // Split-sum BRDF LUT energy attenuation approximation.
    let env_brdf_scale = 1.0 - 0.5 * roughness;
    let specular = [
        f[0] * prefiltered[0] * env_brdf_scale,
        f[1] * prefiltered[1] * env_brdf_scale,
        f[2] * prefiltered[2] * env_brdf_scale,
    ];

    [
        (diffuse[0] + specular[0]) * ao,
        (diffuse[1] + specular[1]) * ao,
        (diffuse[2] + specular[2]) * ao,
    ]
}

/// Full linear-space PBR shading combining directional lights, hemisphere/IBL
/// ambient, and material emissive radiance.
pub fn evaluate_pbr(
    material: &PbrMaterial,
    normal: [f32; 3],
    view_dir: [f32; 3],
    lights: &[DirectionalLight],
    env: &HemisphereEnv,
) -> [f32; 3] {
    let mut color = evaluate_ibl_ambient(material, normal, view_dir, env);
    for light in lights {
        let radiance = scale3(light.color, light.intensity);
        let contrib = evaluate_direct_light(material, normal, view_dir, light.direction, radiance);
        color = add3(color, contrib);
    }
    add3(color, material.emissive)
}

// ---------------------------------------------------------------------------
// Tangent-Space Normal Perturbation
// ---------------------------------------------------------------------------

/// Decode an unsigned `[0, 1]` RGB normal map sample into signed `[-1, 1]`
/// tangent-space coordinates.
#[inline]
pub fn decode_normal_map(rgb01: [f32; 3]) -> [f32; 3] {
    [
        rgb01[0] * 2.0 - 1.0,
        rgb01[1] * 2.0 - 1.0,
        rgb01[2] * 2.0 - 1.0,
    ]
}

/// Perturb a world-space surface `normal` using a tangent-space normal
/// `ts_normal` (signed `[-1, 1]`, where `[0, 0, 1]` is unperturbed) and the
/// orthonormal TBN basis `(tangent, bitangent, normal)`.
///
/// `strength` scales the X/Y perturbation (`0.0` leaves `normal` unchanged,
/// `1.0` applies full normal-map perturbation).
pub fn perturb_normal(
    normal: [f32; 3],
    tangent: [f32; 3],
    bitangent: [f32; 3],
    ts_normal: [f32; 3],
    strength: f32,
) -> [f32; 3] {
    let n = normalize3(normal);
    let t = normalize3(tangent);
    let b = normalize3(bitangent);

    let s = strength.max(0.0);
    let local = normalize3([ts_normal[0] * s, ts_normal[1] * s, ts_normal[2]]);

    let world = [
        t[0] * local[0] + b[0] * local[1] + n[0] * local[2],
        t[1] * local[0] + b[1] * local[1] + n[1] * local[2],
        t[2] * local[0] + b[2] * local[1] + n[2] * local[2],
    ];
    normalize3(world)
}

// ---------------------------------------------------------------------------
// ACES Filmic Tone Mapping & sRGB Transfer Functions
// ---------------------------------------------------------------------------

/// Krzysztof Narkowicz's ACES Filmic tone-mapping curve for a single linear HDR
/// channel. Maps `[0, +inf)` monotonically into `[0, 1]`.
#[inline]
pub fn aces_filmic(x: f32) -> f32 {
    let x = x.max(0.0);
    const A: f32 = 2.51;
    const B: f32 = 0.03;
    const C: f32 = 2.43;
    const D: f32 = 0.59;
    const E: f32 = 0.14;
    let num = x * (A * x + B);
    let den = x * (C * x + D) + E;
    (num / den).clamp(0.0, 1.0)
}

/// Apply [`aces_filmic`] per channel to a linear HDR RGB triplet.
#[inline]
pub fn aces_filmic_rgb(hdr_rgb: [f32; 3]) -> [f32; 3] {
    [
        aces_filmic(hdr_rgb[0]),
        aces_filmic(hdr_rgb[1]),
        aces_filmic(hdr_rgb[2]),
    ]
}

/// IEC 61966-2-1 linear `[0, 1]` to sRGB `[0, 1]` transfer function.
#[inline]
pub fn linear_to_srgb(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.003_130_8 {
        12.92 * c
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

/// IEC 61966-2-1 sRGB `[0, 1]` to linear `[0, 1]` transfer function.
#[inline]
pub fn srgb_to_linear(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.040_45 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// Convert linear RGB `[0, 1]` to sRGB `[0, 1]`.
#[inline]
pub fn linear_to_srgb_rgb(rgb: [f32; 3]) -> [f32; 3] {
    [
        linear_to_srgb(rgb[0]),
        linear_to_srgb(rgb[1]),
        linear_to_srgb(rgb[2]),
    ]
}

/// Convert sRGB `[0, 1]` to linear RGB `[0, 1]`.
#[inline]
pub fn srgb_to_linear_rgb(rgb: [f32; 3]) -> [f32; 3] {
    [
        srgb_to_linear(rgb[0]),
        srgb_to_linear(rgb[1]),
        srgb_to_linear(rgb[2]),
    ]
}

/// Apply exposure scaling, ACES Filmic tone mapping, and sRGB encoding.
#[inline]
pub fn tonemap_and_encode_srgb(hdr_rgb: [f32; 3], exposure: f32) -> [f32; 3] {
    let exp = exposure.max(0.0);
    let exposed = [hdr_rgb[0] * exp, hdr_rgb[1] * exp, hdr_rgb[2] * exp];
    linear_to_srgb_rgb(aces_filmic_rgb(exposed))
}

/// Pack sRGB `[0, 1]` float channels into `0x00RRGGBB`.
#[inline]
pub fn srgb_to_u32(srgb: [f32; 3]) -> u32 {
    let r = (srgb[0].clamp(0.0, 1.0) * 255.0).round() as u32;
    let g = (srgb[1].clamp(0.0, 1.0) * 255.0).round() as u32;
    let b = (srgb[2].clamp(0.0, 1.0) * 255.0).round() as u32;
    (r << 16) | (g << 8) | b
}

// ---------------------------------------------------------------------------
// Internal Vector Math Helpers
// ---------------------------------------------------------------------------

#[inline]
fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

#[inline]
fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
fn add3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

#[inline]
fn sub3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[inline]
fn scale3(v: [f32; 3], s: f32) -> [f32; 3] {
    [v[0] * s, v[1] * s, v[2] * s]
}

#[inline]
fn normalize3(v: [f32; 3]) -> [f32; 3] {
    let len_sq = dot3(v, v);
    if len_sq > 1e-12 {
        scale3(v, len_sq.sqrt().recip())
    } else {
        [0.0, 0.0, 1.0]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn d_ggx_roughness_and_peak_behavior() {
        // Fully rough (r = 1.0): D_GGX is constant 1/PI for all angles.
        let inv_pi = 1.0 / PI;
        assert!((D_GGX(1.0, 1.0) - inv_pi).abs() < 1e-6);
        assert!((D_GGX(0.5, 1.0) - inv_pi).abs() < 1e-6);
        assert!((D_GGX(0.0, 1.0) - inv_pi).abs() < 1e-6);

        // Smoother surface has a strictly sharper highlight peak at N·H = 1
        // and falls off faster away from the highlight.
        let d_smooth_peak = D_GGX(1.0, 0.15);
        let d_rough_peak = D_GGX(1.0, 0.75);
        assert!(d_smooth_peak > d_rough_peak * 10.0);

        let d_smooth_off = D_GGX(0.5, 0.15);
        let d_rough_off = D_GGX(0.5, 0.75);
        assert!(d_smooth_off < d_rough_off);
    }

    #[test]
    fn g_smith_bounds_and_monotonicity() {
        assert_eq!(G_Smith(0.0, 0.8, 0.5), 0.0);
        assert_eq!(G_Smith(0.8, 0.0, 0.5), 0.0);

        let g_low = G_Smith(0.2, 0.2, 0.5);
        let g_mid = G_Smith(0.6, 0.6, 0.5);
        let g_high = G_Smith(1.0, 1.0, 0.5);
        assert!(g_low > 0.0 && g_low < g_mid && g_mid < g_high && g_high <= 1.0);
    }

    #[test]
    fn f_schlick_endpoints_and_monotonicity() {
        let f0 = [0.04, 0.2, 0.8];
        let at_normal = F_Schlick(1.0, f0);
        let at_grazing = F_Schlick(0.0, f0);
        let at_mid = F_Schlick(0.5, f0);

        for i in 0..3 {
            assert!((at_normal[i] - f0[i]).abs() < 1e-6);
            assert!((at_grazing[i] - 1.0).abs() < 1e-6);
            assert!(at_mid[i] > f0[i] && at_mid[i] < 1.0);
        }
    }

    #[test]
    fn pbr_metallic_vs_dielectric_and_ibl_ao() {
        let n = [0.0, 1.0, 0.0];
        let v = [0.0, 1.0, 0.0];
        let l = [0.0, 1.0, 0.0];
        let light = DirectionalLight {
            direction: l,
            color: [1.0, 1.0, 1.0],
            intensity: 2.0,
        };
        let env = HemisphereEnv {
            sky_color: [0.4, 0.6, 1.0],
            ground_color: [0.1, 0.1, 0.1],
            intensity: 0.5,
        };

        let gold = PbrMaterial {
            base_color: [1.0, 0.78, 0.34],
            metallic: 1.0,
            roughness: 0.25,
            emissive: [0.0, 0.0, 0.0],
            ao: 1.0,
        };
        let plastic = PbrMaterial {
            base_color: [1.0, 0.78, 0.34],
            metallic: 0.0,
            roughness: 0.25,
            emissive: [0.0, 0.0, 0.0],
            ao: 1.0,
        };

        // Direct reflection of gold is tinted toward base_color (R > G > B) and brighter
        // than dielectric specular at normal incidence because F0 = base_color vs 0.04.
        let gold_direct = evaluate_direct_light(&gold, n, v, l, [2.0, 2.0, 2.0]);
        let plastic_direct = evaluate_direct_light(&plastic, n, v, l, [2.0, 2.0, 2.0]);
        assert!(gold_direct[0] > gold_direct[1] && gold_direct[1] > gold_direct[2]);
        assert!(gold_direct[0] > plastic_direct[0]);

        // AO linearly scales hemisphere/IBL ambient, while emissive passes straight through.
        let amb_full = evaluate_ibl_ambient(&plastic, n, v, &env);
        let mut plastic_half_ao = plastic;
        plastic_half_ao.ao = 0.5;
        let amb_half = evaluate_ibl_ambient(&plastic_half_ao, n, v, &env);
        for i in 0..3 {
            assert!((amb_half[i] - 0.5 * amb_full[i]).abs() < 1e-6);
        }

        let mut emissive_mat = plastic;
        emissive_mat.emissive = [0.25, 0.5, 0.75];
        let shaded = evaluate_pbr(&emissive_mat, n, v, &[light], &env);
        let base_shaded = evaluate_pbr(&plastic, n, v, &[light], &env);
        for i in 0..3 {
            assert!((shaded[i] - (base_shaded[i] + emissive_mat.emissive[i])).abs() < 1e-6);
        }
    }

    #[test]
    fn tangent_space_normal_perturbation() {
        let n = [0.0, 0.0, 1.0];
        let t = [1.0, 0.0, 0.0];
        let b = [0.0, 1.0, 0.0];

        // Flat tangent normal [0, 0, 1] preserves N.
        let flat = perturb_normal(n, t, b, [0.0, 0.0, 1.0], 1.0);
        assert!((flat[0]).abs() < 1e-6);
        assert!((flat[1]).abs() < 1e-6);
        assert!((flat[2] - 1.0).abs() < 1e-6);

        // Tilted tangent normal tilts N toward +T and remains unit length.
        let tilted = perturb_normal(n, t, b, [0.6, 0.0, 0.8], 1.0);
        assert!((tilted[0] - 0.6).abs() < 1e-5);
        assert!(tilted[1].abs() < 1e-5);
        assert!((tilted[2] - 0.8).abs() < 1e-5);
        let len = (tilted[0] * tilted[0] + tilted[1] * tilted[1] + tilted[2] * tilted[2]).sqrt();
        assert!((len - 1.0).abs() < 1e-6);

        // Strength = 0 cancels perturbation.
        let zero_str = perturb_normal(n, t, b, [0.6, -0.4, 0.8], 0.0);
        assert!((zero_str[2] - 1.0).abs() < 1e-6);

        // Normal-map decode [0.5, 0.5, 1.0] -> [0, 0, 1].
        let decoded = decode_normal_map([0.5, 0.5, 1.0]);
        assert!(decoded[0].abs() < 1e-6 && decoded[1].abs() < 1e-6 && (decoded[2] - 1.0).abs() < 1e-6);
    }

    #[test]
    fn aces_filmic_and_srgb_roundtrip() {
        assert_eq!(aces_filmic(0.0), 0.0);
        assert_eq!(aces_filmic(-1.0), 0.0);
        let a = aces_filmic(0.18);
        let b = aces_filmic(1.0);
        let c = aces_filmic(10.0);
        assert!(a > 0.0 && a < b && b < c && c <= 1.0);

        for &v in &[0.0_f32, 0.001, 0.0031308, 0.05, 0.18, 0.5, 0.9, 1.0] {
            let enc = linear_to_srgb(v);
            let dec = srgb_to_linear(enc);
            assert!(
                (dec - v).abs() < 1e-5,
                "sRGB roundtrip mismatch for {v}: enc={enc}, dec={dec}"
            );
        }

        let packed = srgb_to_u32(tonemap_and_encode_srgb([1.0, 0.5, 0.1], 1.0));
        assert!(packed > 0);
    }
}
