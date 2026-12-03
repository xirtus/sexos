// SPDX-License-Identifier: GPL-3.0-only
//! Three.js-compatible Material, Lighting, Shadow-Map, and Tone-Mapping Engine
//! (`#![no_std]` + `alloc`).
//!
//! Provides pure-Rust, physically-based and classic Three.js shading pipelines
//! for Kaleidoscope's software WebGL/WebGPU renderer:
//! - **Materials**:
//!   - [`MeshBasicMaterial`]: unlit color with opacity, alpha-test, and optional
//!     AO / tone-mapping control.
//!   - [`MeshLambertMaterial`]: energy-conserving Lambertian diffuse BRDF with
//!     ambient, hemisphere, emissive, and AO support.
//!   - [`MeshPhongMaterial`]: Blinn-Phong specular (`shininess`, `specular` F0)
//!     combined with Lambertian diffuse.
//!   - [`MeshStandardMaterial`]: Cook-Torrance GGX metallic/roughness PBR
//!     (`D_GGX`, Smith height-correlated `V_GGX_SmithCorrelated`, `F_Schlick`).
//!   - [`MeshPhysicalMaterial`]: extends [`MeshStandardMaterial`] with IOR,
//!     specular tint/intensity, and a dual-lobe **clearcoat** layer
//!     (`clearcoat`, `clearcoat_roughness`, optional `clearcoat_normal`) with
//!     energy-conserving base attenuation.
//! - **Lights**:
//!   - [`AmbientLight`], [`HemisphereLight`], [`DirectionalLight`],
//!     [`PointLight`] (inverse-square decay + smooth cutoff), and [`SpotLight`]
//!     (cone angle + penumbra smoothstep falloff), unified in [`SceneLights`].
//! - **Shadow Mapping**:
//!   - [`ShadowMap2D`]: 2D depth buffer with light-space projection helpers,
//!     triangle depth rasterizer, normal/depth bias, frustum bounds check, and
//!     3x3 Percentage-Closer Filtering ([`ShadowMap2D::sample_pcf_3x3`]).
//! - **Color Management & Tone Mapping**:
//!   - Exact IEC 61966-2-1 linear/sRGB conversions (`srgb_to_linear`,
//!     `linear_to_srgb`), [`ToneMapping`] (`None`, `Linear`, `Reinhard`, and
//!     Three.js Stephen Hill RRT+ODT `AcesFilmic`), and RGBA8 output encoding.

use alloc::vec;
use alloc::vec::Vec;
use core::f32::consts::PI;

/// `1.0 / PI` used by energy-conserving Lambertian and GGX BRDFs.
pub const RECIPROCAL_PI: f32 = 1.0 / PI;

/// Minimum PBR roughness clamped to prevent GGX microfacet singularities.
pub const MIN_ROUGHNESS: f32 = 0.04;

/// Default dielectric F0 reflectance (`((1.5 - 1.0) / (1.5 + 1.0))^2 = 0.04`).
pub const DEFAULT_DIELECTRIC_F0: f32 = 0.04;

// ============================================================================
// 1. Minimal no_std 3D Vector & 4x4 Matrix Math Helpers
// ============================================================================

#[inline]
pub fn clamp01(x: f32) -> f32 {
    if x < 0.0 {
        0.0
    } else if x > 1.0 {
        1.0
    } else if x.is_nan() {
        0.0
    } else {
        x
    }
}

#[inline]
pub fn saturate3(v: [f32; 3]) -> [f32; 3] {
    [clamp01(v[0]), clamp01(v[1]), clamp01(v[2])]
}

#[inline]
pub fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
pub fn cross3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[inline]
pub fn add3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

#[inline]
pub fn sub3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[inline]
pub fn mul3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] * b[0], a[1] * b[1], a[2] * b[2]]
}

#[inline]
pub fn scale3(a: [f32; 3], s: f32) -> [f32; 3] {
    [a[0] * s, a[1] * s, a[2] * s]
}

#[inline]
pub fn lerp3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    let t = clamp01(t);
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}

#[inline]
pub fn length3(v: [f32; 3]) -> f32 {
    libm::sqrtf(dot3(v, v))
}

#[inline]
pub fn normalize3(v: [f32; 3]) -> [f32; 3] {
    let len = length3(v);
    if len <= 1e-8 {
        [0.0, 0.0, 0.0]
    } else {
        let inv = 1.0 / len;
        [v[0] * inv, v[1] * inv, v[2] * inv]
    }
}

#[inline]
pub fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let denom = edge1 - edge0;
    if libm::fabsf(denom) <= 1e-8 {
        return if x >= edge1 { 1.0 } else { 0.0 };
    }
    let t = clamp01((x - edge0) / denom);
    t * t * (3.0 - 2.0 * t)
}

/// Multiplies a column-major 4x4 matrix (`m[col][row]`, matching WebGL / GLSL /
/// Three.js `Matrix4`) by a 4D vector `[x, y, z, w]`.
#[inline]
pub fn mat4_mul_vec4(m: &[[f32; 4]; 4], v: [f32; 4]) -> [f32; 4] {
    [
        m[0][0] * v[0] + m[1][0] * v[1] + m[2][0] * v[2] + m[3][0] * v[3],
        m[0][1] * v[0] + m[1][1] * v[1] + m[2][1] * v[2] + m[3][1] * v[3],
        m[0][2] * v[0] + m[1][2] * v[1] + m[2][2] * v[2] + m[3][2] * v[3],
        m[0][3] * v[0] + m[1][3] * v[1] + m[2][3] * v[2] + m[3][3] * v[3],
    ]
}

/// Multiplies two column-major 4x4 matrices (`a * b`).
pub fn mat4_mul(a: &[[f32; 4]; 4], b: &[[f32; 4]; 4]) -> [[f32; 4]; 4] {
    let mut out = [[0.0f32; 4]; 4];
    for col in 0..4 {
        out[col] = mat4_mul_vec4(a, b[col]);
    }
    out
}

/// Returns the 4x4 identity matrix (column-major).
pub const fn mat4_identity() -> [[f32; 4]; 4] {
    [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]
}

/// Constructs a right-handed column-major look-at view matrix (OpenGL / Three.js
/// camera convention looking down `-Z`).
pub fn mat4_look_at(eye: [f32; 3], target: [f32; 3], up: [f32; 3]) -> [[f32; 4]; 4] {
    let f = normalize3(sub3(target, eye));
    let mut s = normalize3(cross3(f, up));
    if length3(s) <= 1e-6 {
        // Fallback when view direction is collinear with `up`.
        let fallback_up = if libm::fabsf(f[1]) < 0.99 {
            [0.0, 1.0, 0.0]
        } else {
            [1.0, 0.0, 0.0]
        };
        s = normalize3(cross3(f, fallback_up));
    }
    let u = cross3(s, f);
    [
        [s[0], u[0], -f[0], 0.0],
        [s[1], u[1], -f[1], 0.0],
        [s[2], u[2], -f[2], 0.0],
        [-dot3(s, eye), -dot3(u, eye), dot3(f, eye), 1.0],
    ]
}

/// Constructs a column-major OpenGL / WebGL orthographic projection matrix
/// mapping `[left, right] x [bottom, top] x [-near, -far]` to NDC `[-1, 1]^3`.
pub fn mat4_ortho(
    left: f32,
    right: f32,
    bottom: f32,
    top: f32,
    near: f32,
    far: f32,
) -> [[f32; 4]; 4] {
    let rl = right - left;
    let tb = top - bottom;
    let fn_ = far - near;
    [
        [2.0 / rl, 0.0, 0.0, 0.0],
        [0.0, 2.0 / tb, 0.0, 0.0],
        [0.0, 0.0, -2.0 / fn_, 0.0],
        [
            -(right + left) / rl,
            -(top + bottom) / tb,
            -(far + near) / fn_,
            1.0,
        ],
    ]
}

// ============================================================================
// 2. Color Space Conversion (Linear <-> sRGB) & Tone Mapping (ACES Filmic)
// ============================================================================

/// Converts a single sRGB channel `[0, 1]` to linear light using the exact
/// IEC 61966-2-1 transfer function (matching Three.js `SRGBToLinear`).
#[inline]
pub fn srgb_to_linear_channel(c: f32) -> f32 {
    let c = clamp01(c);
    if c <= 0.0 {
        0.0
    } else if c >= 1.0 {
        1.0
    } else if c <= 0.04045 {
        c / 12.92
    } else {
        libm::powf((c + 0.055) / 1.055, 2.4)
    }
}

/// Converts an sRGB RGB triple to linear RGB.
#[inline]
pub fn srgb_to_linear(rgb: [f32; 3]) -> [f32; 3] {
    [
        srgb_to_linear_channel(rgb[0]),
        srgb_to_linear_channel(rgb[1]),
        srgb_to_linear_channel(rgb[2]),
    ]
}

/// Converts a single linear channel `[0, 1]` to sRGB using the exact
/// IEC 61966-2-1 transfer function (matching Three.js `LinearToSRGB`).
#[inline]
pub fn linear_to_srgb_channel(c: f32) -> f32 {
    let c = clamp01(c);
    if c <= 0.0 {
        0.0
    } else if c >= 1.0 {
        1.0
    } else if c <= 0.0031308 {
        c * 12.92
    } else {
        1.055 * libm::powf(c, 1.0 / 2.4) - 0.055
    }
}

/// Converts a linear RGB triple to sRGB.
#[inline]
pub fn linear_to_srgb(rgb: [f32; 3]) -> [f32; 3] {
    [
        linear_to_srgb_channel(rgb[0]),
        linear_to_srgb_channel(rgb[1]),
        linear_to_srgb_channel(rgb[2]),
    ]
}

/// Three.js renderer tone-mapping modes (`THREE.ToneMapping`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ToneMapping {
    /// Pass-through (clamped to `[0, 1]`, no exposure scaling).
    NoToneMapping,
    /// Linear exposure scaling (`color * exposure`), clamped to `[0, 1]`.
    LinearToneMapping,
    /// Classic Reinhard operator: `c / (1 + c)` after exposure scaling.
    ReinhardToneMapping,
    /// Three.js ACES Filmic (Stephen Hill RRT + ODT matrix fit).
    #[default]
    AcesFilmicToneMapping,
}

#[inline]
fn rrt_and_odt_fit(v: [f32; 3]) -> [f32; 3] {
    let mut out = [0.0f32; 3];
    for i in 0..3 {
        let x = v[i];
        let a = x * (x + 0.024_578_6) - 0.000_090_537;
        let b = x * (0.983_729 * x + 0.432_951) + 0.238_081;
        out[i] = a / b;
    }
    out
}

/// Applies Three.js's ACES Filmic tone-mapping operator (Stephen Hill's RRT+ODT
/// fit with `exposure / 0.6` pre-scale, matching `ACESFilmicToneMapping`).
pub fn aces_filmic_tone_map(hdr_linear: [f32; 3], exposure: f32) -> [f32; 3] {
    let scale = exposure.max(0.0) / 0.6;
    let c = [
        hdr_linear[0].max(0.0) * scale,
        hdr_linear[1].max(0.0) * scale,
        hdr_linear[2].max(0.0) * scale,
    ];

    // sRGB / Rec.709 -> AP1 (ACESInputMat)
    let ap1 = [
        0.597_19 * c[0] + 0.354_58 * c[1] + 0.048_23 * c[2],
        0.076_00 * c[0] + 0.908_34 * c[1] + 0.015_66 * c[2],
        0.028_40 * c[0] + 0.133_83 * c[1] + 0.837_77 * c[2],
    ];

    // Apply RRT and ODT curve fit
    let fitted = rrt_and_odt_fit(ap1);

    // AP1 -> sRGB / Rec.709 (ACESOutputMat)
    let mapped = [
        1.604_75 * fitted[0] - 0.531_08 * fitted[1] - 0.073_67 * fitted[2],
        -0.102_08 * fitted[0] + 1.108_13 * fitted[1] - 0.006_05 * fitted[2],
        -0.003_27 * fitted[0] - 0.072_76 * fitted[1] + 1.076_02 * fitted[2],
    ];

    saturate3(mapped)
}

/// Applies the requested [`ToneMapping`] operator to an HDR linear RGB color.
pub fn tone_map(hdr_linear: [f32; 3], mode: ToneMapping, exposure: f32) -> [f32; 3] {
    let c = [
        hdr_linear[0].max(0.0),
        hdr_linear[1].max(0.0),
        hdr_linear[2].max(0.0),
    ];
    match mode {
        ToneMapping::NoToneMapping => saturate3(c),
        ToneMapping::LinearToneMapping => {
            let e = exposure.max(0.0);
            saturate3(scale3(c, e))
        }
        ToneMapping::ReinhardToneMapping => {
            let e = exposure.max(0.0);
            let scaled = scale3(c, e);
            saturate3([
                scaled[0] / (1.0 + scaled[0]),
                scaled[1] / (1.0 + scaled[1]),
                scaled[2] / (1.0 + scaled[2]),
            ])
        }
        ToneMapping::AcesFilmicToneMapping => aces_filmic_tone_map(c, exposure),
    }
}

/// Converts a tone-mapped (or raw HDR) linear RGB + alpha into RGBA8 bytes,
/// optionally applying IEC 61966-2-1 linear-to-sRGB encoding.
pub fn encode_output_rgba8(
    hdr_linear: [f32; 3],
    alpha: f32,
    mode: ToneMapping,
    exposure: f32,
    output_srgb: bool,
) -> [u8; 4] {
    let mapped = tone_map(hdr_linear, mode, exposure);
    let out = if output_srgb {
        linear_to_srgb(mapped)
    } else {
        saturate3(mapped)
    };
    let to_u8 = |v: f32| (clamp01(v) * 255.0 + 0.5) as u8;
    [to_u8(out[0]), to_u8(out[1]), to_u8(out[2]), to_u8(alpha)]
}

/// Packs `[r, g, b, a]` bytes into `sex-gl`'s little-endian RGBA8 `u32` pixel
/// format (`r | (g << 8) | (b << 16) | (a << 24)`).
#[inline]
pub const fn pack_rgba8_u32(rgba: [u8; 4]) -> u32 {
    (rgba[0] as u32)
        | ((rgba[1] as u32) << 8)
        | ((rgba[2] as u32) << 16)
        | ((rgba[3] as u32) << 24)
}

// ============================================================================
// 3. ShadowMap2D & PCF 3x3 Depth Sampler
// ============================================================================

/// 2D depth shadow map with light-space projection and 3x3 Percentage-Closer
/// Filtering (PCF), matching Three.js `PCFShadowMap`.
#[derive(Clone, Debug, PartialEq)]
pub struct ShadowMap2D {
    pub width: u32,
    pub height: u32,
    /// Depth buffer stored in row-major order (`y * width + x`), values in `[0, 1]`.
    pub depths: Vec<f32>,
    /// Column-major light `projection * view` matrix transforming world positions
    /// into light clip space.
    pub light_view_proj: [[f32; 4]; 4],
    /// Constant depth bias subtracted from the receiver's depth to mitigate
    /// shadow acne (default `0.0005`).
    pub bias: f32,
    /// World-space offset along the surface normal prior to light-space
    /// projection (default `0.0`).
    pub normal_bias: f32,
    /// PCF filter kernel radius in texels (default `1.0`).
    pub radius: f32,
}

impl ShadowMap2D {
    /// Creates a new shadow map cleared to `1.0` (far plane).
    pub fn new(width: u32, height: u32) -> Self {
        let w = width.max(1);
        let h = height.max(1);
        Self {
            width: w,
            height: h,
            depths: vec![1.0; (w as usize) * (h as usize)],
            light_view_proj: mat4_identity(),
            bias: 0.0005,
            normal_bias: 0.0,
            radius: 1.0,
        }
    }

    /// Creates a shadow map configured with a light view-projection matrix.
    pub fn with_matrix(width: u32, height: u32, light_view_proj: [[f32; 4]; 4]) -> Self {
        let mut sm = Self::new(width, height);
        sm.light_view_proj = light_view_proj;
        sm
    }

    /// Clears all depth texels to `depth` (clamped to `[0, 1]`).
    pub fn clear(&mut self, depth: f32) {
        let d = clamp01(depth);
        for cell in self.depths.iter_mut() {
            *cell = d;
        }
    }

    /// Directly writes `depth` at `(x, y)` if in bounds.
    pub fn set_depth(&mut self, x: u32, y: u32, depth: f32) {
        if x < self.width && y < self.height {
            self.depths[(y * self.width + x) as usize] = clamp01(depth);
        }
    }

    /// Depth-tested write: stores `depth` at `(x, y)` only if `depth < current`.
    pub fn write_depth_min(&mut self, x: u32, y: u32, depth: f32) {
        if x < self.width && y < self.height {
            let idx = (y * self.width + x) as usize;
            let d = clamp01(depth);
            if d < self.depths[idx] {
                self.depths[idx] = d;
            }
        }
    }

    /// Reads the depth at `(x, y)`, clamping coordinates to the map edges.
    pub fn get_depth_clamped(&self, x: i32, y: i32) -> f32 {
        let cx = x.clamp(0, self.width as i32 - 1) as u32;
        let cy = y.clamp(0, self.height as i32 - 1) as u32;
        self.depths[(cy * self.width + cx) as usize]
    }

    /// Projects a world-space point into shadow-map `(u, v, depth)` in `[0, 1]^3`.
    /// Returns `None` if behind the light's projection plane (`w <= 1e-6`).
    pub fn project_world_point(&self, world_pos: [f32; 3]) -> Option<[f32; 3]> {
        let clip = mat4_mul_vec4(
            &self.light_view_proj,
            [world_pos[0], world_pos[1], world_pos[2], 1.0],
        );
        if clip[3] <= 1e-6 {
            return None;
        }
        let inv_w = 1.0 / clip[3];
        let ndc_x = clip[0] * inv_w;
        let ndc_y = clip[1] * inv_w;
        let ndc_z = clip[2] * inv_w;
        Some([
            ndc_x * 0.5 + 0.5,
            ndc_y * 0.5 + 0.5,
            ndc_z * 0.5 + 0.5,
        ])
    }

    /// Rasterizes a world-space triangle into the shadow depth buffer using
    /// `self.light_view_proj`. Useful for building shadow maps directly in pure
    /// Rust before shading receivers.
    pub fn rasterize_world_triangle(&mut self, v0: [f32; 3], v1: [f32; 3], v2: [f32; 3]) {
        let (Some(p0), Some(p1), Some(p2)) = (
            self.project_world_point(v0),
            self.project_world_point(v1),
            self.project_world_point(v2),
        ) else {
            return;
        };
        let wf = self.width as f32;
        let hf = self.height as f32;
        let s0 = [p0[0] * wf, p0[1] * hf, p0[2]];
        let s1 = [p1[0] * wf, p1[1] * hf, p1[2]];
        let s2 = [p2[0] * wf, p2[1] * hf, p2[2]];

        let min_x = libm::floorf(s0[0].min(s1[0]).min(s2[0])).max(0.0) as i32;
        let max_x = libm::floorf(s0[0].max(s1[0]).max(s2[0])).min(wf - 1.0) as i32;
        let min_y = libm::floorf(s0[1].min(s1[1]).min(s2[1])).max(0.0) as i32;
        let max_y = libm::floorf(s0[1].max(s1[1]).max(s2[1])).min(hf - 1.0) as i32;

        let edge = |a: [f32; 3], b: [f32; 3], px: f32, py: f32| -> f32 {
            (px - a[0]) * (b[1] - a[1]) - (py - a[1]) * (b[0] - a[0])
        };

        let area = edge(s0, s1, s2[0], s2[1]);
        if libm::fabsf(area) <= 1e-8 {
            return;
        }
        let inv_area = 1.0 / area;

        for y in min_y..=max_y {
            for x in min_x..=max_x {
                let px = x as f32 + 0.5;
                let py = y as f32 + 0.5;
                let w0 = edge(s1, s2, px, py) * inv_area;
                let w1 = edge(s2, s0, px, py) * inv_area;
                let w2 = edge(s0, s1, px, py) * inv_area;
                if w0 >= 0.0 && w1 >= 0.0 && w2 >= 0.0 {
                    let z = w0 * s0[2] + w1 * s1[2] + w2 * s2[2];
                    if (0.0..=1.0).contains(&z) {
                        self.write_depth_min(x as u32, y as u32, z);
                    }
                }
            }
        }
    }

    /// Samples a single texel comparison at UV `(u, v)` against `compare_depth`,
    /// returning `1.0` if lit (`compare_depth <= stored_depth`) or `0.0` if
    /// occluded.
    #[inline]
    fn compare_texel(&self, u: f32, v: f32, compare_depth: f32) -> f32 {
        let tx = libm::floorf(u * self.width as f32) as i32;
        let ty = libm::floorf(v * self.height as f32) as i32;
        let stored = self.get_depth_clamped(tx, ty);
        if compare_depth <= stored {
            1.0
        } else {
            0.0
        }
    }

    /// 3x3 Percentage-Closer Filtering (PCF) depth sampler.
    ///
    /// Evaluates 9 depth comparisons in a 3x3 grid centered at `uv` with step
    /// `radius / (width, height)` and returns the average visibility factor in
    /// `[0.0, 1.0]` (`1.0` = fully lit, `0.0` = fully in shadow). Coordinates
    /// outside `[0, 1]^3` are treated as lit (`1.0`), matching Three.js's
    /// `inFrustum` guard.
    pub fn sample_pcf_3x3(&self, uv: [f32; 2], compare_depth: f32) -> f32 {
        if uv[0] < 0.0
            || uv[0] > 1.0
            || uv[1] < 0.0
            || uv[1] > 1.0
            || compare_depth < 0.0
            || compare_depth > 1.0
        {
            return 1.0;
        }
        let texel_x = self.radius / self.width as f32;
        let texel_y = self.radius / self.height as f32;
        let mut lit = 0.0f32;
        for dy in -1..=1 {
            for dx in -1..=1 {
                let su = uv[0] + (dx as f32) * texel_x;
                let sv = uv[1] + (dy as f32) * texel_y;
                lit += self.compare_texel(su, sv, compare_depth);
            }
        }
        lit / 9.0
    }

    /// Evaluates the 3x3 PCF shadow visibility for a world-space surface point
    /// and normal, applying `normal_bias` and `bias`.
    pub fn sample_world_position(&self, world_pos: [f32; 3], world_normal: [f32; 3]) -> f32 {
        let biased_pos = if self.normal_bias != 0.0 {
            add3(world_pos, scale3(normalize3(world_normal), self.normal_bias))
        } else {
            world_pos
        };
        let Some(proj) = self.project_world_point(biased_pos) else {
            return 1.0;
        };
        if proj[0] < 0.0 || proj[0] > 1.0 || proj[1] < 0.0 || proj[1] > 1.0 || proj[2] > 1.0 {
            return 1.0;
        }
        let compare_depth = (proj[2] - self.bias).max(0.0);
        self.sample_pcf_3x3([proj[0], proj[1]], compare_depth)
    }
}

// ============================================================================
// 4. Three.js Lights
// ============================================================================

/// Omnidirectional constant ambient illumination (`THREE.AmbientLight`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AmbientLight {
    /// Linear RGB color.
    pub color: [f32; 3],
    pub intensity: f32,
}

impl Default for AmbientLight {
    fn default() -> Self {
        Self {
            color: [1.0, 1.0, 1.0],
            intensity: 0.0,
        }
    }
}

/// Two-tone sky/ground hemisphere illumination (`THREE.HemisphereLight`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HemisphereLight {
    /// Linear RGB sky color (when surface normal aligns with `up_direction`).
    pub sky_color: [f32; 3],
    /// Linear RGB ground color (when surface normal opposes `up_direction`).
    pub ground_color: [f32; 3],
    pub intensity: f32,
    /// World-space up vector pointing toward the sky hemisphere (default `+Y`).
    pub up_direction: [f32; 3],
}

impl Default for HemisphereLight {
    fn default() -> Self {
        Self {
            sky_color: [1.0, 1.0, 1.0],
            ground_color: [0.2, 0.2, 0.2],
            intensity: 1.0,
            up_direction: [0.0, 1.0, 0.0],
        }
    }
}

impl HemisphereLight {
    /// Evaluates hemisphere irradiance for a unit surface normal `n`.
    pub fn evaluate_irradiance(&self, n: [f32; 3]) -> [f32; 3] {
        let up = normalize3(self.up_direction);
        let weight = 0.5 * dot3(n, up) + 0.5;
        scale3(lerp3(self.ground_color, self.sky_color, weight), self.intensity.max(0.0))
    }
}

/// Infinite directional light (`THREE.DirectionalLight`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DirectionalLight {
    /// Direction **from the surface toward the light** (matching Three.js
    /// `light.position - light.target`). Normalized automatically during shading.
    pub direction: [f32; 3],
    /// Linear RGB color.
    pub color: [f32; 3],
    pub intensity: f32,
    /// Optional index into [`SceneLights::shadow_maps`].
    pub shadow_map: Option<usize>,
}

impl Default for DirectionalLight {
    fn default() -> Self {
        Self {
            direction: [0.0, 1.0, 0.0],
            color: [1.0, 1.0, 1.0],
            intensity: 1.0,
            shadow_map: None,
        }
    }
}

/// Omnidirectional point light with physically-based inverse-square decay and
/// smooth distance cutoff (`THREE.PointLight`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PointLight {
    pub position: [f32; 3],
    /// Linear RGB color.
    pub color: [f32; 3],
    pub intensity: f32,
    /// Maximum range (`0.0` = infinite range).
    pub distance: f32,
    /// Attenuation exponent (Three.js physical default = `2.0`).
    pub decay: f32,
    /// Optional index into [`SceneLights::shadow_maps`].
    pub shadow_map: Option<usize>,
}

impl Default for PointLight {
    fn default() -> Self {
        Self {
            position: [0.0, 0.0, 0.0],
            color: [1.0, 1.0, 1.0],
            intensity: 1.0,
            distance: 0.0,
            decay: 2.0,
            shadow_map: None,
        }
    }
}

/// Conical spotlight with smooth penumbra and distance attenuation
/// (`THREE.SpotLight`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpotLight {
    pub position: [f32; 3],
    /// World-space direction the spotlight is pointing (from light to target).
    pub direction: [f32; 3],
    /// Linear RGB color.
    pub color: [f32; 3],
    pub intensity: f32,
    /// Maximum range (`0.0` = infinite range).
    pub distance: f32,
    /// Attenuation exponent (Three.js physical default = `2.0`).
    pub decay: f32,
    /// Outer half-cone angle in radians (clamped to `[0, PI/2]`).
    pub angle: f32,
    /// Soft edge fraction `[0, 1]` (`0` = hard edge, `1` = full cone gradient).
    pub penumbra: f32,
    /// Optional index into [`SceneLights::shadow_maps`].
    pub shadow_map: Option<usize>,
}

impl Default for SpotLight {
    fn default() -> Self {
        Self {
            position: [0.0, 5.0, 0.0],
            direction: [0.0, -1.0, 0.0],
            color: [1.0, 1.0, 1.0],
            intensity: 1.0,
            distance: 0.0,
            decay: 2.0,
            angle: PI / 3.0,
            penumbra: 0.0,
            shadow_map: None,
        }
    }
}

/// Three.js `getDistanceAttenuation(lightDistance, cutoffDistance, decayExponent)`.
pub fn distance_attenuation(light_distance: f32, cutoff_distance: f32, decay: f32) -> f32 {
    let d = light_distance.max(0.0);
    let mut falloff = if decay <= 0.0 {
        1.0
    } else {
        1.0 / libm::powf(d, decay).max(0.01)
    };
    if cutoff_distance > 0.0 {
        let ratio = d / cutoff_distance;
        let r2 = ratio * ratio;
        let r4 = r2 * r2;
        let window = clamp01(1.0 - r4);
        falloff *= window * window;
    }
    falloff
}

/// Three.js `getSpotAttenuation(coneCosine, penumbraCosine, angleCosine)`.
pub fn spot_attenuation(angle_rad: f32, penumbra: f32, angle_cos: f32) -> f32 {
    let clamped_angle = angle_rad.clamp(0.0, PI * 0.5);
    let clamped_penumbra = clamp01(penumbra);
    let cone_cos = libm::cosf(clamped_angle);
    let penumbra_cos = libm::cosf(clamped_angle * (1.0 - clamped_penumbra));
    smoothstep(cone_cos, penumbra_cos, angle_cos)
}

/// Collection of lights and shadow maps active for a Three.js scene.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SceneLights {
    pub ambient: Vec<AmbientLight>,
    pub hemisphere: Vec<HemisphereLight>,
    pub directional: Vec<DirectionalLight>,
    pub point: Vec<PointLight>,
    pub spot: Vec<SpotLight>,
    pub shadow_maps: Vec<ShadowMap2D>,
}

impl SceneLights {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a shadow map and returns its index for binding to lights.
    pub fn add_shadow_map(&mut self, map: ShadowMap2D) -> usize {
        let idx = self.shadow_maps.len();
        self.shadow_maps.push(map);
        idx
    }

    fn sample_shadow(
        &self,
        shadow_idx: Option<usize>,
        receive_shadow: bool,
        world_pos: [f32; 3],
        world_normal: [f32; 3],
    ) -> f32 {
        if !receive_shadow {
            return 1.0;
        }
        match shadow_idx.and_then(|i| self.shadow_maps.get(i)) {
            Some(sm) => sm.sample_world_position(world_pos, world_normal),
            None => 1.0,
        }
    }
}

/// Resolved direct light sample at a shading point.
#[derive(Clone, Copy, Debug)]
struct IncidentLight {
    /// Unit vector from surface toward light.
    direction: [f32; 3],
    /// Linear RGB radiance arriving at the surface (includes attenuation and shadow).
    color: [f32; 3],
}

// ============================================================================
// 5. Three.js Materials
// ============================================================================

/// Unlit material (`THREE.MeshBasicMaterial`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MeshBasicMaterial {
    /// Linear RGB base color.
    pub color: [f32; 3],
    pub opacity: f32,
    pub alpha_test: f32,
    pub ao_map_intensity: f32,
    pub tone_mapped: bool,
}

impl Default for MeshBasicMaterial {
    fn default() -> Self {
        Self {
            color: [1.0, 1.0, 1.0],
            opacity: 1.0,
            alpha_test: 0.0,
            ao_map_intensity: 1.0,
            tone_mapped: true,
        }
    }
}

/// Non-shiny Lambertian diffuse material (`THREE.MeshLambertMaterial`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MeshLambertMaterial {
    /// Linear RGB diffuse color.
    pub color: [f32; 3],
    /// Linear RGB emissive color.
    pub emissive: [f32; 3],
    pub emissive_intensity: f32,
    pub opacity: f32,
    pub alpha_test: f32,
    pub ao_map_intensity: f32,
    pub receive_shadow: bool,
    pub tone_mapped: bool,
}

impl Default for MeshLambertMaterial {
    fn default() -> Self {
        Self {
            color: [1.0, 1.0, 1.0],
            emissive: [0.0, 0.0, 0.0],
            emissive_intensity: 1.0,
            opacity: 1.0,
            alpha_test: 0.0,
            ao_map_intensity: 1.0,
            receive_shadow: true,
            tone_mapped: true,
        }
    }
}

/// Shiny Blinn-Phong material (`THREE.MeshPhongMaterial`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MeshPhongMaterial {
    /// Linear RGB diffuse color.
    pub color: [f32; 3],
    /// Linear RGB specular reflectance color.
    pub specular: [f32; 3],
    /// Specular exponent (Three.js default = `30.0`).
    pub shininess: f32,
    /// Linear RGB emissive color.
    pub emissive: [f32; 3],
    pub emissive_intensity: f32,
    pub opacity: f32,
    pub alpha_test: f32,
    pub ao_map_intensity: f32,
    pub receive_shadow: bool,
    pub tone_mapped: bool,
}

impl Default for MeshPhongMaterial {
    fn default() -> Self {
        Self {
            color: [1.0, 1.0, 1.0],
            specular: [0.067, 0.067, 0.067], // ~#111111 in Three.js
            shininess: 30.0,
            emissive: [0.0, 0.0, 0.0],
            emissive_intensity: 1.0,
            opacity: 1.0,
            alpha_test: 0.0,
            ao_map_intensity: 1.0,
            receive_shadow: true,
            tone_mapped: true,
        }
    }
}

/// Physically-based GGX metallic/roughness material (`THREE.MeshStandardMaterial`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MeshStandardMaterial {
    /// Linear RGB base color (albedo).
    pub color: [f32; 3],
    /// Surface roughness in `[0, 1]` (clamped to `[MIN_ROUGHNESS, 1.0]`).
    pub roughness: f32,
    /// Metallic factor in `[0, 1]` (`0` = dielectric, `1` = conductor).
    pub metalness: f32,
    /// Linear RGB emissive color.
    pub emissive: [f32; 3],
    pub emissive_intensity: f32,
    pub env_map_intensity: f32,
    pub opacity: f32,
    pub alpha_test: f32,
    pub ao_map_intensity: f32,
    pub receive_shadow: bool,
    pub tone_mapped: bool,
}

impl Default for MeshStandardMaterial {
    fn default() -> Self {
        Self {
            color: [1.0, 1.0, 1.0],
            roughness: 1.0,
            metalness: 0.0,
            emissive: [0.0, 0.0, 0.0],
            emissive_intensity: 1.0,
            env_map_intensity: 1.0,
            opacity: 1.0,
            alpha_test: 0.0,
            ao_map_intensity: 1.0,
            receive_shadow: true,
            tone_mapped: true,
        }
    }
}

/// Extended PBR material with dielectric IOR, specular tint, and a dual-lobe
/// clearcoat layer (`THREE.MeshPhysicalMaterial`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MeshPhysicalMaterial {
    /// Underlying metallic/roughness parameters.
    pub base: MeshStandardMaterial,
    /// Clearcoat layer intensity in `[0, 1]`.
    pub clearcoat: f32,
    /// Clearcoat layer roughness in `[0, 1]` (clamped to `[MIN_ROUGHNESS, 1.0]`).
    pub clearcoat_roughness: f32,
    /// Index of refraction for non-metallic surfaces (default `1.5`, giving F0 = `0.04`).
    pub ior: f32,
    /// Scalar multiplier for dielectric specular reflectance (default `1.0`).
    pub specular_intensity: f32,
    /// Linear RGB tint for dielectric specular reflectance (default `[1, 1, 1]`).
    pub specular_color: [f32; 3],
}

impl Default for MeshPhysicalMaterial {
    fn default() -> Self {
        Self {
            base: MeshStandardMaterial::default(),
            clearcoat: 0.0,
            clearcoat_roughness: 0.0,
            ior: 1.5,
            specular_intensity: 1.0,
            specular_color: [1.0, 1.0, 1.0],
        }
    }
}

impl MeshPhysicalMaterial {
    /// Computes the dielectric specular F0 from `ior`, `specular_color`, and
    /// `specular_intensity` following Three.js `MeshPhysicalMaterial`.
    pub fn dielectric_f0(&self) -> [f32; 3] {
        let ior = self.ior.clamp(1.0, 2.333);
        let r = (ior - 1.0) / (ior + 1.0);
        let base_f0 = r * r;
        let intensity = clamp01(self.specular_intensity);
        [
            (base_f0 * self.specular_color[0].max(0.0)).min(1.0) * intensity,
            (base_f0 * self.specular_color[1].max(0.0)).min(1.0) * intensity,
            (base_f0 * self.specular_color[2].max(0.0)).min(1.0) * intensity,
        ]
    }
}

/// Unified Three.js material enum for dispatch in [`shade_surface`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ThreeMaterial {
    Basic(MeshBasicMaterial),
    Lambert(MeshLambertMaterial),
    Phong(MeshPhongMaterial),
    Standard(MeshStandardMaterial),
    Physical(MeshPhysicalMaterial),
}

// ============================================================================
// 6. Microfacet & Classic BRDF Building Blocks
// ============================================================================

/// Schlick Fresnel approximation for RGB F0.
#[inline]
pub fn f_schlick(f0: [f32; 3], f90: f32, dot_vh: f32) -> [f32; 3] {
    let fresnel = libm::powf(clamp01(1.0 - dot_vh), 5.0);
    [
        f0[0] + (f90 - f0[0]) * fresnel,
        f0[1] + (f90 - f0[1]) * fresnel,
        f0[2] + (f90 - f0[2]) * fresnel,
    ]
}

/// Scalar Schlick Fresnel approximation (used for clearcoat attenuation).
#[inline]
pub fn f_schlick_scalar(f0: f32, f90: f32, dot_vh: f32) -> f32 {
    let fresnel = libm::powf(clamp01(1.0 - dot_vh), 5.0);
    f0 + (f90 - f0) * fresnel
}

/// Roughness-aware Schlick Fresnel for indirect/IBL specular reflection.
#[inline]
pub fn f_schlick_roughness(f0: [f32; 3], dot_nv: f32, roughness: f32) -> [f32; 3] {
    let fresnel = libm::powf(clamp01(1.0 - dot_nv), 5.0);
    let max_f = 1.0 - clamp01(roughness);
    [
        f0[0] + (max_f.max(f0[0]) - f0[0]) * fresnel,
        f0[1] + (max_f.max(f0[1]) - f0[1]) * fresnel,
        f0[2] + (max_f.max(f0[2]) - f0[2]) * fresnel,
    ]
}

/// Trowbridge-Reitz GGX Normal Distribution Function (`D_GGX`).
#[inline]
pub fn d_ggx(alpha: f32, dot_nh: f32) -> f32 {
    let a2 = alpha * alpha;
    let denom = dot_nh * dot_nh * (a2 - 1.0) + 1.0;
    a2 / (PI * denom * denom).max(1e-20)
}

/// Smith height-correlated GGX geometric visibility term (`V_GGX_SmithCorrelated`),
/// already divided by `4 * dot_nl * dot_nv`.
#[inline]
pub fn v_ggx_smith_correlated(alpha: f32, dot_nl: f32, dot_nv: f32) -> f32 {
    let a2 = alpha * alpha;
    let gv = dot_nl * libm::sqrtf(a2 + (1.0 - a2) * dot_nv * dot_nv);
    let gl = dot_nv * libm::sqrtf(a2 + (1.0 - a2) * dot_nl * dot_nl);
    0.5 / (gv + gl).max(1e-6)
}

/// Evaluates the Cook-Torrance GGX specular BRDF for a single light direction.
#[inline]
pub fn brdf_ggx(
    f0: [f32; 3],
    roughness: f32,
    n: [f32; 3],
    v: [f32; 3],
    l: [f32; 3],
) -> ([f32; 3], [f32; 3]) {
    let dot_nl = dot3(n, l).max(0.0);
    if dot_nl <= 0.0 {
        return ([0.0; 3], [0.0; 3]);
    }
    let dot_nv = dot3(n, v).max(1e-4);
    let h = normalize3(add3(l, v));
    let dot_nh = dot3(n, h).max(0.0);
    let dot_vh = dot3(v, h).max(0.0);

    let r = roughness.clamp(MIN_ROUGHNESS, 1.0);
    let alpha = r * r;
    let f = f_schlick(f0, 1.0, dot_vh);
    let vis = v_ggx_smith_correlated(alpha, dot_nl, dot_nv);
    let ndf = d_ggx(alpha, dot_nh);
    (scale3(f, vis * ndf), f)
}

/// Evaluates Three.js's energy-normalized Blinn-Phong specular BRDF.
#[inline]
pub fn brdf_blinn_phong(
    specular_color: [f32; 3],
    shininess: f32,
    n: [f32; 3],
    v: [f32; 3],
    l: [f32; 3],
) -> [f32; 3] {
    let dot_nl = dot3(n, l).max(0.0);
    if dot_nl <= 0.0 {
        return [0.0; 3];
    }
    let h = normalize3(add3(l, v));
    let dot_nh = dot3(n, h).max(0.0);
    let dot_vh = dot3(v, h).max(0.0);
    let s = shininess.max(1e-4);

    let f = f_schlick(specular_color, 1.0, dot_vh);
    let g = 0.25; // Three.js G_BlinnPhong_Implicit
    let d = RECIPROCAL_PI * (s * 0.5 + 1.0) * libm::powf(dot_nh, s);
    scale3(f, g * d)
}

// ============================================================================
// 7. Surface Input, Render Output Settings & Unified Shading Entrypoint
// ============================================================================

/// Per-fragment geometric and auxiliary inputs passed to [`shade_surface`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SurfaceInput {
    /// World-space fragment position.
    pub position: [f32; 3],
    /// World-space surface normal (normalized internally).
    pub normal: [f32; 3],
    /// World-space camera/eye position.
    pub camera_position: [f32; 3],
    /// Optional separate normal for [`MeshPhysicalMaterial`] clearcoat layer.
    pub clearcoat_normal: Option<[f32; 3]>,
    /// Linear RGB vertex-color or albedo texture modulation (default `[1, 1, 1]`).
    pub vertex_color: [f32; 3],
    /// Ambient occlusion factor in `[0, 1]` (`1.0` = unoccluded).
    pub ao: f32,
    /// Optional pre-filtered environment / IBL radiance in linear RGB.
    pub env_radiance: Option<[f32; 3]>,
}

impl Default for SurfaceInput {
    fn default() -> Self {
        Self {
            position: [0.0, 0.0, 0.0],
            normal: [0.0, 1.0, 0.0],
            camera_position: [0.0, 0.0, 5.0],
            clearcoat_normal: None,
            vertex_color: [1.0, 1.0, 1.0],
            ao: 1.0,
            env_radiance: None,
        }
    }
}

/// Renderer-level color management and tone-mapping configuration.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RenderOutputConfig {
    pub tone_mapping: ToneMapping,
    pub exposure: f32,
    pub output_srgb: bool,
}

impl Default for RenderOutputConfig {
    fn default() -> Self {
        Self {
            tone_mapping: ToneMapping::AcesFilmicToneMapping,
            exposure: 1.0,
            output_srgb: true,
        }
    }
}

/// Complete shaded fragment result from [`shade_surface`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShaderOutput {
    /// Unclamped HDR linear RGB radiance before tone mapping.
    pub linear_rgb: [f32; 3],
    /// Linear RGB after tone mapping (clamped to `[0, 1]`).
    pub tone_mapped_rgb: [f32; 3],
    /// Display-encoded RGB (sRGB if `output_srgb` is true, else `tone_mapped_rgb`).
    pub display_rgb: [f32; 3],
    /// Final alpha in `[0, 1]`.
    pub alpha: f32,
    /// Packed RGBA8 byte array.
    pub rgba8: [u8; 4],
    /// True when the fragment failed `alpha < alpha_test` and should be discarded.
    pub discarded: bool,
}

impl ShaderOutput {
    /// Packs `self.rgba8` into `sex-gl`'s RGBA8 `u32` framebuffer format.
    #[inline]
    pub const fn packed_u32(&self) -> u32 {
        pack_rgba8_u32(self.rgba8)
    }
}

fn collect_direct_lights(
    lights: &SceneLights,
    receive_shadow: bool,
    pos: [f32; 3],
    normal: [f32; 3],
) -> Vec<IncidentLight> {
    let mut out =
        Vec::with_capacity(lights.directional.len() + lights.point.len() + lights.spot.len());

    for l in &lights.directional {
        let dir = normalize3(l.direction);
        let shadow = lights.sample_shadow(l.shadow_map, receive_shadow, pos, normal);
        let radiance = scale3(l.color, l.intensity.max(0.0) * shadow);
        out.push(IncidentLight {
            direction: dir,
            color: radiance,
        });
    }

    for l in &lights.point {
        let to_light = sub3(l.position, pos);
        let dist = length3(to_light);
        let dir = if dist <= 1e-8 {
            [0.0, 1.0, 0.0]
        } else {
            scale3(to_light, 1.0 / dist)
        };
        let atten = distance_attenuation(dist, l.distance, l.decay);
        let shadow = lights.sample_shadow(l.shadow_map, receive_shadow, pos, normal);
        let radiance = scale3(l.color, l.intensity.max(0.0) * atten * shadow);
        out.push(IncidentLight {
            direction: dir,
            color: radiance,
        });
    }

    for l in &lights.spot {
        let to_light = sub3(l.position, pos);
        let dist = length3(to_light);
        let dir = if dist <= 1e-8 {
            [0.0, 1.0, 0.0]
        } else {
            scale3(to_light, 1.0 / dist)
        };
        let spot_dir = normalize3(l.direction);
        // Angle between light-to-fragment (-dir) and spotlight axis (spot_dir).
        let angle_cos = dot3(scale3(dir, -1.0), spot_dir);
        let spot_factor = spot_attenuation(l.angle, l.penumbra, angle_cos);
        let dist_factor = distance_attenuation(dist, l.distance, l.decay);
        let shadow = lights.sample_shadow(l.shadow_map, receive_shadow, pos, normal);
        let radiance = scale3(l.color, l.intensity.max(0.0) * spot_factor * dist_factor * shadow);
        out.push(IncidentLight {
            direction: dir,
            color: radiance,
        });
    }

    out
}

fn evaluate_indirect_diffuse_irradiance(lights: &SceneLights, n: [f32; 3]) -> [f32; 3] {
    let mut irr = [0.0f32; 3];
    for a in &lights.ambient {
        irr = add3(irr, scale3(a.color, a.intensity.max(0.0)));
    }
    for h in &lights.hemisphere {
        irr = add3(irr, h.evaluate_irradiance(n));
    }
    irr
}

#[inline]
fn effective_ao(ao: f32, intensity: f32) -> f32 {
    clamp01((clamp01(ao) - 1.0) * clamp01(intensity) + 1.0)
}

fn finalize_output(
    linear_rgb: [f32; 3],
    opacity: f32,
    alpha_test: f32,
    tone_mapped: bool,
    config: &RenderOutputConfig,
) -> ShaderOutput {
    let alpha = clamp01(opacity);
    let discarded = alpha_test > 0.0 && alpha < alpha_test;
    let mode = if tone_mapped {
        config.tone_mapping
    } else {
        ToneMapping::NoToneMapping
    };
    let tone_mapped_rgb = tone_map(linear_rgb, mode, config.exposure);
    let display_rgb = if config.output_srgb {
        linear_to_srgb(tone_mapped_rgb)
    } else {
        tone_mapped_rgb
    };
    let to_u8 = |v: f32| (clamp01(v) * 255.0 + 0.5) as u8;
    let rgba8 = [
        to_u8(display_rgb[0]),
        to_u8(display_rgb[1]),
        to_u8(display_rgb[2]),
        to_u8(alpha),
    ];
    ShaderOutput {
        linear_rgb,
        tone_mapped_rgb,
        display_rgb,
        alpha,
        rgba8,
        discarded,
    }
}

/// Evaluates [`MeshBasicMaterial`] (unlit).
pub fn shade_basic(
    mat: &MeshBasicMaterial,
    surface: &SurfaceInput,
    config: &RenderOutputConfig,
) -> ShaderOutput {
    let ao = effective_ao(surface.ao, mat.ao_map_intensity);
    let linear_rgb = scale3(mul3(mat.color, surface.vertex_color), ao);
    finalize_output(
        linear_rgb,
        mat.opacity,
        mat.alpha_test,
        mat.tone_mapped,
        config,
    )
}

/// Evaluates [`MeshLambertMaterial`] (Lambertian diffuse + indirect + emissive).
pub fn shade_lambert(
    mat: &MeshLambertMaterial,
    surface: &SurfaceInput,
    lights: &SceneLights,
    config: &RenderOutputConfig,
) -> ShaderOutput {
    let n = normalize3(surface.normal);
    let diffuse_color = mul3(mat.color, surface.vertex_color);
    let ao = effective_ao(surface.ao, mat.ao_map_intensity);

    let direct_lights = collect_direct_lights(lights, mat.receive_shadow, surface.position, n);
    let mut direct_diffuse = [0.0f32; 3];
    for dl in &direct_lights {
        let dot_nl = dot3(n, dl.direction).max(0.0);
        if dot_nl > 0.0 {
            let irr = scale3(dl.color, dot_nl);
            direct_diffuse = add3(direct_diffuse, mul3(scale3(diffuse_color, RECIPROCAL_PI), irr));
        }
    }

    let indirect_irr = evaluate_indirect_diffuse_irradiance(lights, n);
    let indirect_diffuse = scale3(mul3(diffuse_color, indirect_irr), ao);
    let emissive = scale3(mat.emissive, mat.emissive_intensity.max(0.0));
    let linear_rgb = add3(add3(direct_diffuse, indirect_diffuse), emissive);

    finalize_output(
        linear_rgb,
        mat.opacity,
        mat.alpha_test,
        mat.tone_mapped,
        config,
    )
}

/// Evaluates [`MeshPhongMaterial`] (Lambertian diffuse + Blinn-Phong specular).
pub fn shade_phong(
    mat: &MeshPhongMaterial,
    surface: &SurfaceInput,
    lights: &SceneLights,
    config: &RenderOutputConfig,
) -> ShaderOutput {
    let n = normalize3(surface.normal);
    let v = normalize3(sub3(surface.camera_position, surface.position));
    let diffuse_color = mul3(mat.color, surface.vertex_color);
    let ao = effective_ao(surface.ao, mat.ao_map_intensity);

    let direct_lights = collect_direct_lights(lights, mat.receive_shadow, surface.position, n);
    let mut direct_total = [0.0f32; 3];
    for dl in &direct_lights {
        let dot_nl = dot3(n, dl.direction).max(0.0);
        if dot_nl > 0.0 {
            let irr = scale3(dl.color, dot_nl);
            let diff = mul3(scale3(diffuse_color, RECIPROCAL_PI), irr);
            let spec = mul3(brdf_blinn_phong(mat.specular, mat.shininess, n, v, dl.direction), irr);
            direct_total = add3(direct_total, add3(diff, spec));
        }
    }

    let indirect_irr = evaluate_indirect_diffuse_irradiance(lights, n);
    let indirect_diffuse = scale3(mul3(diffuse_color, indirect_irr), ao);
    let emissive = scale3(mat.emissive, mat.emissive_intensity.max(0.0));
    let linear_rgb = add3(add3(direct_total, indirect_diffuse), emissive);

    finalize_output(
        linear_rgb,
        mat.opacity,
        mat.alpha_test,
        mat.tone_mapped,
        config,
    )
}

/// Evaluates [`MeshStandardMaterial`] (GGX metallic/roughness PBR).
pub fn shade_standard(
    mat: &MeshStandardMaterial,
    surface: &SurfaceInput,
    lights: &SceneLights,
    config: &RenderOutputConfig,
) -> ShaderOutput {
    let phys = MeshPhysicalMaterial {
        base: *mat,
        clearcoat: 0.0,
        clearcoat_roughness: 0.0,
        ior: 1.5,
        specular_intensity: 1.0,
        specular_color: [1.0, 1.0, 1.0],
    };
    shade_physical(&phys, surface, lights, config)
}

/// Evaluates [`MeshPhysicalMaterial`] (GGX metallic/roughness + IOR/specular +
/// energy-conserving clearcoat dual-lobe PBR).
pub fn shade_physical(
    mat: &MeshPhysicalMaterial,
    surface: &SurfaceInput,
    lights: &SceneLights,
    config: &RenderOutputConfig,
) -> ShaderOutput {
    let base = &mat.base;
    let n = normalize3(surface.normal);
    let v = normalize3(sub3(surface.camera_position, surface.position));
    let dot_nv = dot3(n, v).max(1e-4);

    let albedo = mul3(base.color, surface.vertex_color);
    let metalness = clamp01(base.metalness);
    let roughness = base.roughness.clamp(MIN_ROUGHNESS, 1.0);
    let ao = effective_ao(surface.ao, base.ao_map_intensity);

    let diffuse_color = scale3(albedo, 1.0 - metalness);
    let f0_dielectric = mat.dielectric_f0();
    let f0 = lerp3(f0_dielectric, albedo, metalness);

    let clearcoat = clamp01(mat.clearcoat);
    let cc_roughness = mat.clearcoat_roughness.clamp(MIN_ROUGHNESS, 1.0);
    let nc = surface.clearcoat_normal.map(normalize3).unwrap_or(n);
    let dot_nv_cc = dot3(nc, v).max(1e-4);
    let cc_fresnel_view = if clearcoat > 0.0 {
        f_schlick_scalar(DEFAULT_DIELECTRIC_F0, 1.0, dot_nv_cc)
    } else {
        0.0
    };
    let cc_base_atten = 1.0 - clearcoat * cc_fresnel_view;

    let direct_lights = collect_direct_lights(lights, base.receive_shadow, surface.position, n);
    let mut direct_base = [0.0f32; 3];
    let mut direct_clearcoat = [0.0f32; 3];

    for dl in &direct_lights {
        let dot_nl = dot3(n, dl.direction).max(0.0);
        if dot_nl > 0.0 {
            let irr = scale3(dl.color, dot_nl);
            let (spec_brdf, fresnel) = brdf_ggx(f0, roughness, n, v, dl.direction);
            let kd = [
                (1.0 - fresnel[0]).max(0.0),
                (1.0 - fresnel[1]).max(0.0),
                (1.0 - fresnel[2]).max(0.0),
            ];
            let diff = mul3(mul3(scale3(diffuse_color, RECIPROCAL_PI), kd), irr);
            let spec = mul3(spec_brdf, irr);
            direct_base = add3(direct_base, add3(diff, spec));
        }

        if clearcoat > 0.0 {
            let dot_nl_cc = dot3(nc, dl.direction).max(0.0);
            if dot_nl_cc > 0.0 {
                let cc_irr = scale3(dl.color, dot_nl_cc);
                let (cc_spec_brdf, _) = brdf_ggx(
                    [DEFAULT_DIELECTRIC_F0; 3],
                    cc_roughness,
                    nc,
                    v,
                    dl.direction,
                );
                direct_clearcoat = add3(direct_clearcoat, mul3(cc_spec_brdf, cc_irr));
            }
        }
    }

    let indirect_irr = evaluate_indirect_diffuse_irradiance(lights, n);
    let indirect_diffuse = scale3(mul3(diffuse_color, indirect_irr), ao);

    let mut indirect_specular = [0.0f32; 3];
    let mut indirect_clearcoat = [0.0f32; 3];
    if let Some(env_rad) = surface.env_radiance {
        let env_scale = base.env_map_intensity.max(0.0) * ao;
        let f_ibl = f_schlick_roughness(f0, dot_nv, roughness);
        indirect_specular = scale3(mul3(env_rad, f_ibl), env_scale);
        if clearcoat > 0.0 {
            let cc_f_ibl = f_schlick_roughness([DEFAULT_DIELECTRIC_F0; 3], dot_nv_cc, cc_roughness);
            indirect_clearcoat = scale3(mul3(env_rad, cc_f_ibl), env_scale);
        }
    }

    let base_total = add3(add3(direct_base, indirect_diffuse), indirect_specular);
    let cc_total = scale3(add3(direct_clearcoat, indirect_clearcoat), clearcoat);
    let emissive = scale3(base.emissive, base.emissive_intensity.max(0.0));

    let linear_rgb = add3(add3(scale3(base_total, cc_base_atten), cc_total), emissive);

    finalize_output(
        linear_rgb,
        base.opacity,
        base.alpha_test,
        base.tone_mapped,
        config,
    )
}

/// Unified Three.js shading entrypoint dispatching across all supported
/// materials.
pub fn shade_surface(
    material: &ThreeMaterial,
    surface: &SurfaceInput,
    lights: &SceneLights,
    config: &RenderOutputConfig,
) -> ShaderOutput {
    match material {
        ThreeMaterial::Basic(m) => shade_basic(m, surface, config),
        ThreeMaterial::Lambert(m) => shade_lambert(m, surface, lights, config),
        ThreeMaterial::Phong(m) => shade_phong(m, surface, lights, config),
        ThreeMaterial::Standard(m) => shade_standard(m, surface, lights, config),
        ThreeMaterial::Physical(m) => shade_physical(m, surface, lights, config),
    }
}

// ============================================================================
// 8. Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn approx_eq(a: f32, b: f32, eps: f32) -> bool {
        libm::fabsf(a - b) <= eps
    }

    fn approx_vec3(a: [f32; 3], b: [f32; 3], eps: f32) -> bool {
        approx_eq(a[0], b[0], eps) && approx_eq(a[1], b[1], eps) && approx_eq(a[2], b[2], eps)
    }

    fn raw_linear_config() -> RenderOutputConfig {
        RenderOutputConfig {
            tone_mapping: ToneMapping::NoToneMapping,
            exposure: 1.0,
            output_srgb: false,
        }
    }

    #[test]
    fn srgb_linear_roundtrip_and_endpoints() {
        assert_eq!(srgb_to_linear_channel(0.0), 0.0);
        assert_eq!(srgb_to_linear_channel(1.0), 1.0);
        assert_eq!(linear_to_srgb_channel(0.0), 0.0);
        assert_eq!(linear_to_srgb_channel(1.0), 1.0);

        // Mid-grey sRGB 0.5 -> ~0.214 linear -> 0.5 sRGB
        let lin = srgb_to_linear_channel(0.5);
        assert!(approx_eq(lin, 0.214_041_14, 1e-4), "lin={lin}");
        let back = linear_to_srgb_channel(lin);
        assert!(approx_eq(back, 0.5, 1e-4), "back={back}");

        // Linear segment below knee (0.04045)
        let low = srgb_to_linear_channel(0.02);
        assert!(approx_eq(low, 0.02 / 12.92, 1e-6));
        assert!(approx_eq(linear_to_srgb_channel(low), 0.02, 1e-6));

        // Full RGB roundtrip
        let srgb = [0.1, 0.5, 0.9];
        let rt = linear_to_srgb(srgb_to_linear(srgb));
        assert!(approx_vec3(rt, srgb, 1e-4));
    }

    #[test]
    fn aces_filmic_tone_mapping_monotonic_and_hdr_compressive() {
        let black = aces_filmic_tone_map([0.0, 0.0, 0.0], 1.0);
        assert!(approx_vec3(black, [0.0, 0.0, 0.0], 1e-4));

        // Monotonic across increasing HDR luminance
        let mut prev = -1.0f32;
        for &l in &[0.05, 0.18, 0.5, 1.0, 2.5, 10.0, 50.0] {
            let mapped = aces_filmic_tone_map([l, l, l], 1.0);
            assert!(mapped[0] > prev, "expected monotonic increase at l={l}");
            assert!(mapped[0] <= 1.0);
            // Neutral greys remain neutral
            assert!(approx_eq(mapped[0], mapped[1], 2e-3));
            assert!(approx_eq(mapped[1], mapped[2], 2e-3));
            prev = mapped[0];
        }

        // High HDR value compresses cleanly below 1.0 rather than hard clipping early
        let bright = aces_filmic_tone_map([4.0, 4.0, 4.0], 1.0);
        assert!(bright[0] > 0.85 && bright[0] < 1.0, "bright={bright:?}");

        // Higher exposure increases output brightness
        let low_exp = aces_filmic_tone_map([0.5, 0.5, 0.5], 0.5);
        let high_exp = aces_filmic_tone_map([0.5, 0.5, 0.5], 2.0);
        assert!(high_exp[0] > low_exp[0]);

        // RGBA8 packing matches sex-gl layout (r | g<<8 | b<<16 | a<<24)
        let rgba = encode_output_rgba8([1.0, 0.0, 0.0], 0.5, ToneMapping::NoToneMapping, 1.0, true);
        assert_eq!(rgba[0], 255);
        assert_eq!(rgba[1], 0);
        assert_eq!(rgba[2], 0);
        assert_eq!(rgba[3], 128);
        assert_eq!(pack_rgba8_u32(rgba), 255 | (128u32 << 24));
    }

    #[test]
    fn mesh_basic_material_is_unlit_and_supports_alpha_test() {
        let mut lights = SceneLights::new();
        lights.directional.push(DirectionalLight {
            direction: [0.0, 1.0, 0.0],
            color: [10.0, 10.0, 10.0],
            intensity: 5.0,
            shadow_map: None,
        });

        let mat = ThreeMaterial::Basic(MeshBasicMaterial {
            color: [0.25, 0.5, 0.75],
            opacity: 0.4,
            alpha_test: 0.5,
            ao_map_intensity: 1.0,
            tone_mapped: false,
        });
        let surface = SurfaceInput {
            vertex_color: [1.0, 1.0, 1.0],
            ao: 1.0,
            ..SurfaceInput::default()
        };

        let out = shade_surface(&mat, &surface, &lights, &RenderOutputConfig::default());
        assert!(out.discarded, "opacity 0.4 < alpha_test 0.5 must discard");
        // Ignores directional light completely
        assert!(approx_vec3(out.linear_rgb, [0.25, 0.5, 0.75], 1e-5));
        // tone_mapped == false bypasses ACES tone mapping
        assert!(approx_vec3(out.tone_mapped_rgb, [0.25, 0.5, 0.75], 1e-5));
    }

    #[test]
    fn mesh_lambert_diffuse_cosine_law_and_hemisphere_light() {
        let mut lights = SceneLights::new();
        // Intensity = PI so a perpendicular white surface has linear_rgb = 1.0
        lights.directional.push(DirectionalLight {
            direction: [0.0, 1.0, 0.0],
            color: [1.0, 1.0, 1.0],
            intensity: PI,
            shadow_map: None,
        });

        let mat = ThreeMaterial::Lambert(MeshLambertMaterial {
            color: [1.0, 0.5, 0.25],
            ..MeshLambertMaterial::default()
        });

        let top = SurfaceInput {
            normal: [0.0, 1.0, 0.0],
            ..SurfaceInput::default()
        };
        let out_top = shade_surface(&mat, &top, &lights, &raw_linear_config());
        assert!(approx_vec3(out_top.linear_rgb, [1.0, 0.5, 0.25], 1e-5));

        // 60 degrees off normal -> cos(60 deg) = 0.5
        let tilted = SurfaceInput {
            normal: [libm::sqrtf(3.0) * 0.5, 0.5, 0.0],
            ..SurfaceInput::default()
        };
        let out_tilted = shade_surface(&mat, &tilted, &lights, &raw_linear_config());
        assert!(approx_vec3(out_tilted.linear_rgb, [0.5, 0.25, 0.125], 1e-4));

        // Backfacing normal receives 0 direct light
        let back = SurfaceInput {
            normal: [0.0, -1.0, 0.0],
            ..SurfaceInput::default()
        };
        let out_back = shade_surface(&mat, &back, &lights, &raw_linear_config());
        assert!(approx_vec3(out_back.linear_rgb, [0.0, 0.0, 0.0], 1e-6));

        // HemisphereLight blends sky (+Y) and ground (-Y)
        let mut hemi_lights = SceneLights::new();
        hemi_lights.hemisphere.push(HemisphereLight {
            sky_color: [0.2, 0.4, 1.0],
            ground_color: [0.8, 0.4, 0.1],
            intensity: 1.0,
            up_direction: [0.0, 1.0, 0.0],
        });
        let white_lambert = ThreeMaterial::Lambert(MeshLambertMaterial::default());
        let sky_out = shade_surface(&white_lambert, &top, &hemi_lights, &raw_linear_config());
        let gnd_out = shade_surface(&white_lambert, &back, &hemi_lights, &raw_linear_config());
        let mid_surface = SurfaceInput {
            normal: [1.0, 0.0, 0.0],
            ..SurfaceInput::default()
        };
        let mid_out = shade_surface(
            &white_lambert,
            &mid_surface,
            &hemi_lights,
            &raw_linear_config(),
        );
        assert!(approx_vec3(sky_out.linear_rgb, [0.2, 0.4, 1.0], 1e-5));
        assert!(approx_vec3(gnd_out.linear_rgb, [0.8, 0.4, 0.1], 1e-5));
        assert!(approx_vec3(mid_out.linear_rgb, [0.5, 0.4, 0.55], 1e-5));
    }

    #[test]
    fn mesh_phong_specular_highlight_peaks_at_half_vector() {
        let mut lights = SceneLights::new();
        lights.directional.push(DirectionalLight {
            direction: [0.0, 1.0, 0.0],
            color: [1.0, 1.0, 1.0],
            intensity: PI,
            shadow_map: None,
        });

        let mat = ThreeMaterial::Phong(MeshPhongMaterial {
            color: [0.1, 0.1, 0.1],
            specular: [1.0, 1.0, 1.0],
            shininess: 64.0,
            ..MeshPhongMaterial::default()
        });

        // View aligned with light and normal => H == N => peak specular
        let peak_surface = SurfaceInput {
            position: [0.0, 0.0, 0.0],
            normal: [0.0, 1.0, 0.0],
            camera_position: [0.0, 5.0, 0.0],
            ..SurfaceInput::default()
        };
        // Off-axis view => much weaker specular
        let off_surface = SurfaceInput {
            position: [0.0, 0.0, 0.0],
            normal: [0.0, 1.0, 0.0],
            camera_position: [5.0, 1.0, 0.0],
            ..SurfaceInput::default()
        };

        let peak = shade_surface(&mat, &peak_surface, &lights, &raw_linear_config());
        let off = shade_surface(&mat, &off_surface, &lights, &raw_linear_config());
        assert!(
            peak.linear_rgb[0] > off.linear_rgb[0] * 3.0,
            "peak={:?} off={:?}",
            peak.linear_rgb,
            off.linear_rgb
        );
    }

    #[test]
    fn mesh_standard_ggx_metallic_roughness_behavior() {
        let mut lights = SceneLights::new();
        lights.directional.push(DirectionalLight {
            direction: [0.0, 1.0, 0.0],
            color: [1.0, 1.0, 1.0],
            intensity: PI,
            shadow_map: None,
        });

        let surface = SurfaceInput {
            position: [0.0, 0.0, 0.0],
            normal: [0.0, 1.0, 0.0],
            camera_position: [0.0, 5.0, 0.0],
            ..SurfaceInput::default()
        };

        // Smooth dielectric has sharper/stronger specular peak than rough dielectric
        let smooth_dielectric = ThreeMaterial::Standard(MeshStandardMaterial {
            color: [0.8, 0.2, 0.2],
            roughness: 0.1,
            metalness: 0.0,
            ..MeshStandardMaterial::default()
        });
        let rough_dielectric = ThreeMaterial::Standard(MeshStandardMaterial {
            color: [0.8, 0.2, 0.2],
            roughness: 0.9,
            metalness: 0.0,
            ..MeshStandardMaterial::default()
        });
        let out_smooth = shade_surface(&smooth_dielectric, &surface, &lights, &raw_linear_config());
        let out_rough = shade_surface(&rough_dielectric, &surface, &lights, &raw_linear_config());
        assert!(
            out_smooth.linear_rgb[0] > out_rough.linear_rgb[0],
            "smooth={:?} rough={:?}",
            out_smooth.linear_rgb,
            out_rough.linear_rgb
        );

        // Pure gold conductor tints specular by albedo and has zero diffuse ambient
        let mut amb_only = SceneLights::new();
        amb_only.ambient.push(AmbientLight {
            color: [1.0, 1.0, 1.0],
            intensity: 1.0,
        });
        let gold = ThreeMaterial::Standard(MeshStandardMaterial {
            color: [1.0, 0.765, 0.336],
            roughness: 0.2,
            metalness: 1.0,
            ..MeshStandardMaterial::default()
        });
        let gold_amb = shade_surface(&gold, &surface, &amb_only, &raw_linear_config());
        assert!(
            approx_vec3(gold_amb.linear_rgb, [0.0, 0.0, 0.0], 1e-6),
            "metalness=1 must have zero diffuse ambient"
        );

        let gold_lit = shade_surface(&gold, &surface, &lights, &raw_linear_config());
        assert!(gold_lit.linear_rgb[0] > gold_lit.linear_rgb[1]);
        assert!(gold_lit.linear_rgb[1] > gold_lit.linear_rgb[2]);
        assert!(gold_lit.linear_rgb[2] > 0.0);
    }

    #[test]
    fn mesh_physical_clearcoat_reduces_to_standard_when_zero_and_adds_lobe_when_enabled() {
        let mut lights = SceneLights::new();
        lights.directional.push(DirectionalLight {
            direction: [0.0, 1.0, 0.0],
            color: [1.0, 1.0, 1.0],
            intensity: PI,
            shadow_map: None,
        });

        let surface = SurfaceInput {
            position: [0.0, 0.0, 0.0],
            normal: [0.0, 1.0, 0.0],
            camera_position: [0.0, 5.0, 0.0],
            ..SurfaceInput::default()
        };

        let base = MeshStandardMaterial {
            color: [0.8, 0.05, 0.05],
            roughness: 0.85,
            metalness: 0.0,
            ..MeshStandardMaterial::default()
        };

        let std_out = shade_standard(&base, &surface, &lights, &raw_linear_config());
        let phys_no_cc = MeshPhysicalMaterial {
            base,
            clearcoat: 0.0,
            clearcoat_roughness: 0.05,
            ..MeshPhysicalMaterial::default()
        };
        let phys_no_cc_out = shade_physical(&phys_no_cc, &surface, &lights, &raw_linear_config());
        assert!(approx_vec3(std_out.linear_rgb, phys_no_cc_out.linear_rgb, 1e-6));

        // Enabling glossy clearcoat on a rough red base adds a sharp white specular highlight
        let phys_with_cc = MeshPhysicalMaterial {
            base,
            clearcoat: 1.0,
            clearcoat_roughness: 0.06,
            ..MeshPhysicalMaterial::default()
        };
        let phys_cc_out = shade_physical(&phys_with_cc, &surface, &lights, &raw_linear_config());
        // Blue channel is tiny on rough red base, but clearcoat adds strong white reflection
        assert!(
            phys_cc_out.linear_rgb[2] > std_out.linear_rgb[2] * 5.0,
            "cc={:?} base={:?}",
            phys_cc_out.linear_rgb,
            std_out.linear_rgb
        );
    }

    #[test]
    fn point_and_spot_light_attenuation_and_cone_falloff() {
        // PointLight inverse-square decay + smooth cutoff
        let a_near = distance_attenuation(1.0, 10.0, 2.0);
        let a_mid = distance_attenuation(2.0, 10.0, 2.0);
        let a_far = distance_attenuation(10.0, 10.0, 2.0);
        assert!(a_near > a_mid * 3.5);
        assert!(approx_eq(a_far, 0.0, 1e-6));

        // SpotLight: center of cone = 1.0, outside cone = 0.0, inside penumbra = smooth
        let mut lights = SceneLights::new();
        lights.spot.push(SpotLight {
            position: [0.0, 4.0, 0.0],
            direction: [0.0, -1.0, 0.0],
            color: [1.0, 1.0, 1.0],
            intensity: 16.0 * PI,
            distance: 20.0,
            decay: 2.0,
            angle: PI / 4.0, // 45 deg half-angle
            penumbra: 0.5,
            shadow_map: None,
        });

        let mat = ThreeMaterial::Lambert(MeshLambertMaterial::default());
        let center = SurfaceInput {
            position: [0.0, 0.0, 0.0],
            normal: [0.0, 1.0, 0.0],
            ..SurfaceInput::default()
        };
        let edge = SurfaceInput {
            position: [3.0, 0.0, 0.0], // ~36.8 deg (inside penumbra 22.5..45 deg)
            normal: [0.0, 1.0, 0.0],
            ..SurfaceInput::default()
        };
        let outside = SurfaceInput {
            position: [5.0, 0.0, 0.0], // ~51.3 deg (outside 45 deg cone)
            normal: [0.0, 1.0, 0.0],
            ..SurfaceInput::default()
        };

        let out_c = shade_surface(&mat, &center, &lights, &raw_linear_config());
        let out_e = shade_surface(&mat, &edge, &lights, &raw_linear_config());
        let out_o = shade_surface(&mat, &outside, &lights, &raw_linear_config());
        assert!(out_c.linear_rgb[0] > 0.9);
        assert!(out_e.linear_rgb[0] > 0.0 && out_e.linear_rgb[0] < out_c.linear_rgb[0]);
        assert!(approx_eq(out_o.linear_rgb[0], 0.0, 1e-6));
    }

    #[test]
    fn shadow_map_pcf_3x3_soft_edge_and_world_projection() {
        // Light looking straight down -Y onto an orthographic [-5, 5]^2 box, near=1, far=11
        let view = mat4_look_at([0.0, 6.0, 0.0], [0.0, 0.0, 0.0], [0.0, 0.0, -1.0]);
        let proj = mat4_ortho(-5.0, 5.0, -5.0, 5.0, 1.0, 11.0);
        let light_vp = mat4_mul(&proj, &view);

        let mut sm = ShadowMap2D::with_matrix(32, 32, light_vp);
        sm.bias = 0.002;

        // Rasterize a 4x4 occluder quad at y = 2.0 covering x in [-2, 2], z in [-2, 2]
        sm.rasterize_world_triangle([-2.0, 2.0, -2.0], [2.0, 2.0, -2.0], [2.0, 2.0, 2.0]);
        sm.rasterize_world_triangle([-2.0, 2.0, -2.0], [2.0, 2.0, 2.0], [-2.0, 2.0, 2.0]);

        // Directly under the occluder at y = 0.0 -> fully shadowed (0.0)
        let vis_shadowed = sm.sample_world_position([0.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
        assert!(approx_eq(vis_shadowed, 0.0, 1e-6), "vis={vis_shadowed}");

        // Above the occluder at y = 3.0 -> fully lit (1.0)
        let vis_above = sm.sample_world_position([0.0, 3.0, 0.0], [0.0, 1.0, 0.0]);
        assert!(approx_eq(vis_above, 1.0, 1e-6), "vis={vis_above}");

        // Far outside the occluder at x = 4.0, y = 0.0 -> fully lit (1.0)
        let vis_lit = sm.sample_world_position([4.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
        assert!(approx_eq(vis_lit, 1.0, 1e-6), "vis={vis_lit}");

        // Right on the shadow boundary (x = 2.0, z = 0.0) -> PCF 3x3 gives partial visibility (0 < v < 1)
        let vis_edge = sm.sample_world_position([2.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
        assert!(
            vis_edge > 0.0 && vis_edge < 1.0,
            "PCF 3x3 boundary must be soft, got {vis_edge}"
        );

        // Outside the light frustum -> lit (1.0)
        let vis_outside = sm.sample_world_position([50.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
        assert!(approx_eq(vis_outside, 1.0, 1e-6));

        // End-to-end shading with directional light + shadow map
        let mut lights = SceneLights::new();
        let sm_idx = lights.add_shadow_map(sm);
        lights.directional.push(DirectionalLight {
            direction: [0.0, 1.0, 0.0],
            color: [1.0, 1.0, 1.0],
            intensity: PI,
            shadow_map: Some(sm_idx),
        });

        let mat = ThreeMaterial::Standard(MeshStandardMaterial {
            color: [0.9, 0.9, 0.9],
            roughness: 0.7,
            metalness: 0.0,
            receive_shadow: true,
            ..MeshStandardMaterial::default()
        });
        let shadowed_frag = SurfaceInput {
            position: [0.0, 0.0, 0.0],
            normal: [0.0, 1.0, 0.0],
            camera_position: [0.0, 5.0, 5.0],
            ..SurfaceInput::default()
        };
        let lit_frag = SurfaceInput {
            position: [4.0, 0.0, 0.0],
            normal: [0.0, 1.0, 0.0],
            camera_position: [4.0, 5.0, 5.0],
            ..SurfaceInput::default()
        };
        let out_shadow = shade_surface(&mat, &shadowed_frag, &lights, &RenderOutputConfig::default());
        let out_lit = shade_surface(&mat, &lit_frag, &lights, &RenderOutputConfig::default());
        assert!(approx_vec3(out_shadow.linear_rgb, [0.0, 0.0, 0.0], 1e-6));
        assert!(out_lit.linear_rgb[0] > 0.5);
        assert!(out_lit.rgba8[0] > 180);

        // Material with receive_shadow == false ignores shadow map
        let unshadowed_mat = ThreeMaterial::Standard(MeshStandardMaterial {
            color: [0.9, 0.9, 0.9],
            roughness: 0.7,
            metalness: 0.0,
            receive_shadow: false,
            ..MeshStandardMaterial::default()
        });
        let out_unshadowed = shade_surface(
            &unshadowed_mat,
            &shadowed_frag,
            &lights,
            &RenderOutputConfig::default(),
        );
        assert!(out_unshadowed.linear_rgb[0] > 0.5);
    }

    #[test]
    fn shadow_map_pcf_3x3_exact_tap_fractions() {
        let mut sm = ShadowMap2D::new(4, 4);
        sm.clear(1.0);
        // Occlude the 2x2 bottom-left quadrant (x in 0..2, y in 0..2) at depth 0.25
        for y in 0..2 {
            for x in 0..2 {
                sm.set_depth(x, y, 0.25);
            }
        }
        // Sample centered at texel (1, 1) -> UV (1.5/4, 1.5/4):
        // 3x3 grid covers x in {0, 1, 2}, y in {0, 1, 2}; 4 of 9 texels are occluded (0.25 < 0.5)
        // so 5 of 9 texels are lit!
        let vis = sm.sample_pcf_3x3([1.5 / 4.0, 1.5 / 4.0], 0.5);
        assert!(approx_eq(vis, 5.0 / 9.0, 1e-5), "expected 5/9, got {vis}");

        // Compare depth closer than occluder (0.1 <= 0.25) -> 9/9 lit
        assert!(approx_eq(
            sm.sample_pcf_3x3([1.5 / 4.0, 1.5 / 4.0], 0.1),
            1.0,
            1e-6
        ));
    }

    #[test]
    fn physical_clearcoat_normal_ior_ibl_and_emissive() {
        let mut lights = SceneLights::new();
        lights.directional.push(DirectionalLight {
            direction: [0.0, 1.0, 0.0],
            color: [1.0, 1.0, 1.0],
            intensity: PI,
            shadow_map: None,
        });

        let mat = ThreeMaterial::Physical(MeshPhysicalMaterial {
            base: MeshStandardMaterial {
                color: [0.2, 0.2, 0.2],
                roughness: 0.5,
                metalness: 0.0,
                emissive: [0.1, 0.2, 0.3],
                emissive_intensity: 2.0,
                env_map_intensity: 1.0,
                ..MeshStandardMaterial::default()
            },
            clearcoat: 1.0,
            clearcoat_roughness: 0.05,
            ior: 2.0, // higher IOR -> higher dielectric F0 (~0.111 vs 0.04)
            specular_intensity: 1.0,
            specular_color: [1.0, 0.9, 0.8],
        });

        // Clearcoat normal aligned with light/view vs tilted away
        let aligned = SurfaceInput {
            position: [0.0, 0.0, 0.0],
            normal: [0.0, 1.0, 0.0],
            camera_position: [0.0, 5.0, 0.0],
            clearcoat_normal: Some([0.0, 1.0, 0.0]),
            env_radiance: Some([0.5, 0.5, 0.5]),
            ..SurfaceInput::default()
        };
        let tilted_cc = SurfaceInput {
            clearcoat_normal: Some(normalize3([0.6, 0.8, 0.0])),
            ..aligned
        };

        let out_aligned = shade_surface(&mat, &aligned, &lights, &raw_linear_config());
        let out_tilted = shade_surface(&mat, &tilted_cc, &lights, &raw_linear_config());
        assert!(
            out_aligned.linear_rgb[0] > out_tilted.linear_rgb[0] * 2.0,
            "aligned={:?} tilted={:?}",
            out_aligned.linear_rgb,
            out_tilted.linear_rgb
        );

        // Emissive persists even with no lights and no env map
        let dark_surface = SurfaceInput {
            env_radiance: None,
            ..aligned
        };
        let out_emissive = shade_surface(&mat, &dark_surface, &SceneLights::new(), &raw_linear_config());
        assert!(approx_vec3(out_emissive.linear_rgb, [0.2, 0.4, 0.6], 1e-5));
    }

    #[test]
    fn tone_mapping_modes_reinhard_linear_and_none() {
        let hdr = [2.0, 1.0, 0.5];
        let none = tone_map(hdr, ToneMapping::NoToneMapping, 3.0);
        assert!(approx_vec3(none, [1.0, 1.0, 0.5], 1e-6));

        let lin = tone_map(hdr, ToneMapping::LinearToneMapping, 0.5);
        assert!(approx_vec3(lin, [1.0, 0.5, 0.25], 1e-6));

        let reinhard = tone_map(hdr, ToneMapping::ReinhardToneMapping, 1.0);
        assert!(approx_vec3(reinhard, [2.0 / 3.0, 0.5, 1.0 / 3.0], 1e-5));
    }
}
