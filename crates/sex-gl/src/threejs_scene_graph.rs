// SPDX-License-Identifier: GPL-3.0-only
//! Three.js / Babylon.js-Compatible 3D Scene Graph, Frustum Culling,
//! Instancing, PBR Light Packer, Cascaded Shadow Splits & Skeletal Skinning
//! (`#![no_std]` + `alloc`).
//!
//! Pure-Rust, zero-dependency, `#![forbid(unsafe_code)]` 3D scene runtime
//! engineered for Kaleidoscope's WebGL2 and WebGPU rendering backends:
//! - **Transform Hierarchy**: [`SceneGraph`], [`NodeId`], [`Transform3D`]
//!   (TRS with unit [`Quat`]), and column-major [`Mat4`] with dirty-flag
//!   world-matrix propagation ([`SceneGraph::update_world_matrices`]) and
//!   parent/child cycle rejection.
//! - **Camera & 6-Plane Frustum Culling**: [`Camera`] (`Perspective` and
//!   `Orthographic` for both OpenGL `[-1, 1]` and WebGPU `[0, 1]` depth
//!   ranges), Gribb-Hartmann [`Frustum`] plane extraction, [`Aabb`] and
//!   [`BoundingSphere`] intersection tests, and front-to-back opaque +
//!   back-to-front transparent sorted [`DrawQueue`].
//! - **Instanced Mesh Batching**: [`InstancedMesh`] and [`InstanceBuffer`]
//!   packing per-instance `Mat4` + RGBA color into flat std140/WGSL-aligned
//!   `Vec<f32>` (20 floats / 80 bytes per instance) with per-instance frustum
//!   culling.
//! - **PBR Light Uniform Packer & 4-Cascade Shadow Splits**: [`PbrLightList`]
//!   (`Directional`, `Point`, `Spot`) packed into 16-byte aligned std140 GPU
//!   buffers, plus Zhang practical split-scheme [`compute_csm_splits`]
//!   producing 4 monotonic light-space shadow cascades.
//! - **Skeletal Skinning & Morph Targets**: [`Skeleton`], [`Bone`],
//!   [`compute_skin_matrices`] (`world_bone * inverse_bind_matrix`), CPU/GPU
//!   skinning helpers, and weighted [`blend_morph_targets`] for positions and
//!   normals.

#![forbid(unsafe_code)]

extern crate alloc;

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cmp::Ordering;
use core::f32::consts::{FRAC_PI_2, LN_2, PI};
use core::fmt;

// ============================================================================
// 1. Pure no_std Floating-Point Math Primitives
// ============================================================================

#[inline]
fn fabs(x: f32) -> f32 {
    f32::from_bits(x.to_bits() & 0x7fff_ffff)
}

#[inline]
fn floor_f32(x: f32) -> f32 {
    let i = x as i64;
    let f = i as f32;
    if x < f {
        f - 1.0
    } else {
        f
    }
}

/// Pure `no_std` IEEE-754 square root using bit-level initial guess and
/// 4 Newton-Raphson iterations.
#[inline]
pub fn sqrt_f32(x: f32) -> f32 {
    if x <= 0.0 {
        return if x == 0.0 { x } else { f32::NAN };
    }
    if !x.is_finite() {
        return x;
    }
    // Initial approximation via half-exponent bit trick.
    let mut y = f32::from_bits((x.to_bits() >> 1) + 0x1fc0_0000);
    y = 0.5 * (y + x / y);
    y = 0.5 * (y + x / y);
    y = 0.5 * (y + x / y);
    y = 0.5 * (y + x / y);
    y
}

/// Pure `no_std` sine and cosine via Cody-Waite range reduction to `[-PI/2, PI/2]`
/// and degree-9/10 minimax/Taylor polynomials (max error < 1e-6).
pub fn sin_cos_f32(x: f32) -> (f32, f32) {
    let two_pi = 2.0 * PI;
    let k = floor_f32((x + PI) / two_pi);
    let mut r = x - k * two_pi; // in [-PI, PI]
    let mut cos_sign = 1.0_f32;
    if r > FRAC_PI_2 {
        r = PI - r;
        cos_sign = -1.0;
    } else if r < -FRAC_PI_2 {
        r = -PI - r;
        cos_sign = -1.0;
    }
    let r2 = r * r;
    // sin(r) = r * (1 - r^2/6 + r^4/120 - r^6/5040 + r^8/362880)
    let sin_val = r
        * (1.0
            + r2 * (-1.0 / 6.0
                + r2 * (1.0 / 120.0 + r2 * (-1.0 / 5040.0 + r2 * (1.0 / 362_880.0)))));
    // cos(r) = 1 - r^2/2 + r^4/24 - r^6/720 + r^8/40320 - r^10/3628800
    let cos_val = cos_sign
        * (1.0
            + r2 * (-0.5
                + r2 * (1.0 / 24.0
                    + r2 * (-1.0 / 720.0
                        + r2 * (1.0 / 40_320.0 - r2 * (1.0 / 3_628_800.0))))));
    (sin_val, cos_val)
}

#[inline]
pub fn tan_f32(x: f32) -> f32 {
    let (s, c) = sin_cos_f32(x);
    s / c
}

/// Pure `no_std` natural logarithm for positive finite `x`.
fn ln_f32(x: f32) -> f32 {
    if x <= 0.0 {
        return f32::NEG_INFINITY;
    }
    if !x.is_finite() {
        return x;
    }
    let bits = x.to_bits();
    let exp_unbiased = ((bits >> 23) & 0xff) as i32 - 127;
    // Mantissa m in [1.0, 2.0)
    let m = f32::from_bits((bits & 0x007f_ffff) | 0x3f80_0000);
    // ln(m) = 2 * (t + t^3/3 + t^5/5 + t^7/7 + t^9/9), where t = (m - 1)/(m + 1)
    let t = (m - 1.0) / (m + 1.0);
    let t2 = t * t;
    let poly = 2.0
        * t
        * (1.0
            + t2 * (1.0 / 3.0
                + t2 * (1.0 / 5.0 + t2 * (1.0 / 7.0 + t2 * (1.0 / 9.0 + t2 * (1.0 / 11.0))))));
    (exp_unbiased as f32) * LN_2 + poly
}

/// Pure `no_std` exponential `e^x`.
fn exp_f32(x: f32) -> f32 {
    if x < -87.0 {
        return 0.0;
    }
    if x > 88.0 {
        return f32::INFINITY;
    }
    let k = floor_f32(x / LN_2 + 0.5);
    let r = x - k * LN_2; // |r| <= LN_2 / 2
    let poly = 1.0
        + r * (1.0
            + r * (0.5
                + r * (1.0 / 6.0
                    + r * (1.0 / 24.0 + r * (1.0 / 120.0 + r * (1.0 / 720.0))))));
    let ki = k as i32;
    let scale_bits = ((ki + 127).clamp(1, 254) as u32) << 23;
    poly * f32::from_bits(scale_bits)
}

/// Pure `no_std` power `base^exp` for positive `base`.
#[inline]
fn pow_f32(base: f32, exp: f32) -> f32 {
    if base <= 0.0 {
        return 0.0;
    }
    if exp == 0.0 {
        return 1.0;
    }
    exp_f32(exp * ln_f32(base))
}

#[inline]
fn clamp_f32(x: f32, lo: f32, hi: f32) -> f32 {
    if x < lo {
        lo
    } else if x > hi {
        hi
    } else {
        x
    }
}

#[inline]
fn cmp_f32(a: f32, b: f32) -> Ordering {
    a.total_cmp(&b)
}

// ============================================================================
// 2. 3D Vectors, Quaternions, and Column-Major 4x4 Matrices
// ============================================================================

/// 3D vector in right-handed Three.js / WebGL / WebGPU world space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Vec3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

impl Vec3 {
    pub const ZERO: Self = Self { x: 0.0, y: 0.0, z: 0.0 };
    pub const ONE: Self = Self { x: 1.0, y: 1.0, z: 1.0 };
    pub const X: Self = Self { x: 1.0, y: 0.0, z: 0.0 };
    pub const Y: Self = Self { x: 0.0, y: 1.0, z: 0.0 };
    pub const Z: Self = Self { x: 0.0, y: 0.0, z: 1.0 };

    #[inline] pub const fn new(x: f32, y: f32, z: f32) -> Self { Self { x, y, z } }
    #[inline] pub const fn from_array(a: [f32; 3]) -> Self { Self { x: a[0], y: a[1], z: a[2] } }
    #[inline] pub const fn to_array(self) -> [f32; 3] { [self.x, self.y, self.z] }
    #[inline] pub fn add(self, o: Self) -> Self { Self::new(self.x + o.x, self.y + o.y, self.z + o.z) }
    #[inline] pub fn sub(self, o: Self) -> Self { Self::new(self.x - o.x, self.y - o.y, self.z - o.z) }
    #[inline] pub fn scale(self, s: f32) -> Self { Self::new(self.x * s, self.y * s, self.z * s) }
    #[inline] pub fn dot(self, o: Self) -> f32 { self.x * o.x + self.y * o.y + self.z * o.z }
    #[inline] pub fn length_sq(self) -> f32 { self.dot(self) }
    #[inline] pub fn length(self) -> f32 { sqrt_f32(self.length_sq()) }
    #[inline] pub fn distance_sq(self, o: Self) -> f32 { self.sub(o).length_sq() }

    #[inline]
    pub fn cross(self, o: Self) -> Self {
        Self::new(
            self.y * o.z - self.z * o.y,
            self.z * o.x - self.x * o.z,
            self.x * o.y - self.y * o.x,
        )
    }

    #[inline]
    pub fn normalize(self) -> Self {
        let len = self.length();
        if len > 1e-12 { self.scale(1.0 / len) } else { Self::ZERO }
    }

    #[inline]
    pub fn min(self, o: Self) -> Self {
        Self::new(
            if self.x < o.x { self.x } else { o.x },
            if self.y < o.y { self.y } else { o.y },
            if self.z < o.z { self.z } else { o.z },
        )
    }

    #[inline]
    pub fn max(self, o: Self) -> Self {
        Self::new(
            if self.x > o.x { self.x } else { o.x },
            if self.y > o.y { self.y } else { o.y },
            if self.z > o.z { self.z } else { o.z },
        )
    }
}

/// 4D homogeneous vector.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Vec4 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub w: f32,
}

impl Vec4 {
    #[inline] pub const fn new(x: f32, y: f32, z: f32, w: f32) -> Self { Self { x, y, z, w } }
    #[inline] pub fn add(self, o: Self) -> Self { Self::new(self.x + o.x, self.y + o.y, self.z + o.z, self.w + o.w) }
    #[inline] pub fn sub(self, o: Self) -> Self { Self::new(self.x - o.x, self.y - o.y, self.z - o.z, self.w - o.w) }
}

/// Unit quaternion `(x, y, z, w)` matching Three.js `THREE.Quaternion` and
/// glTF 2.0 conventions.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Quat {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub w: f32,
}

impl Quat {
    pub const IDENTITY: Self = Self { x: 0.0, y: 0.0, z: 0.0, w: 1.0 };

    #[inline] pub const fn new(x: f32, y: f32, z: f32, w: f32) -> Self { Self { x, y, z, w } }
    #[inline] pub fn conjugate(self) -> Self { Self::new(-self.x, -self.y, -self.z, self.w) }

    #[inline]
    pub fn normalize(self) -> Self {
        let len = sqrt_f32(self.x * self.x + self.y * self.y + self.z * self.z + self.w * self.w);
        if len > 1e-12 {
            let inv = 1.0 / len;
            Self::new(self.x * inv, self.y * inv, self.z * inv, self.w * inv)
        } else {
            Self::IDENTITY
        }
    }

    /// Construct a unit quaternion from an axis and angle in radians.
    pub fn from_axis_angle(axis: Vec3, angle_rad: f32) -> Self {
        let n = axis.normalize();
        let (s, c) = sin_cos_f32(angle_rad * 0.5);
        Self::new(n.x * s, n.y * s, n.z * s, c).normalize()
    }

    /// Construct a unit quaternion from intrinsic XYZ Euler angles (radians).
    pub fn from_euler_xyz(rx: f32, ry: f32, rz: f32) -> Self {
        Self::from_axis_angle(Vec3::X, rx)
            .mul(Self::from_axis_angle(Vec3::Y, ry))
            .mul(Self::from_axis_angle(Vec3::Z, rz))
            .normalize()
    }

    #[inline]
    pub fn mul(self, rhs: Self) -> Self {
        Self::new(
            self.w * rhs.x + self.x * rhs.w + self.y * rhs.z - self.z * rhs.y,
            self.w * rhs.y - self.x * rhs.z + self.y * rhs.w + self.z * rhs.x,
            self.w * rhs.z + self.x * rhs.y - self.y * rhs.x + self.z * rhs.w,
            self.w * rhs.w - self.x * rhs.x - self.y * rhs.y - self.z * rhs.z,
        )
    }

    /// Rotate a 3D vector by this unit quaternion.
    #[inline]
    pub fn rotate_vec3(self, v: Vec3) -> Vec3 {
        let q = self.normalize();
        let qv = Vec3::new(q.x, q.y, q.z);
        let t = qv.cross(v).scale(2.0);
        v.add(t.scale(q.w)).add(qv.cross(t))
    }
}

/// Column-major 4x4 matrix (`m[col * 4 + row]`), matching Three.js `Matrix4`,
/// WebGL2 / GLSL `mat4`, and WebGPU / WGSL `mat4x4<f32>`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mat4 {
    pub m: [f32; 16],
}

impl Mat4 {
    pub const IDENTITY: Self = Self {
        m: [
            1.0, 0.0, 0.0, 0.0, // col 0
            0.0, 1.0, 0.0, 0.0, // col 1
            0.0, 0.0, 1.0, 0.0, // col 2
            0.0, 0.0, 0.0, 1.0, // col 3
        ],
    };

    pub const ZERO: Self = Self { m: [0.0; 16] };

    #[inline] pub const fn from_cols_array(m: [f32; 16]) -> Self { Self { m } }
    #[inline] pub const fn as_slice(&self) -> &[f32; 16] { &self.m }
    #[inline] pub fn row(&self, r: usize) -> Vec4 { Vec4::new(self.m[r], self.m[4 + r], self.m[8 + r], self.m[12 + r]) }
    #[inline] pub fn col(&self, c: usize) -> Vec4 { let i = c * 4; Vec4::new(self.m[i], self.m[i + 1], self.m[i + 2], self.m[i + 3]) }
    #[inline] pub fn translation(&self) -> Vec3 { Vec3::new(self.m[12], self.m[13], self.m[14]) }

    #[inline]
    pub fn from_translation(t: Vec3) -> Self {
        let mut out = Self::IDENTITY;
        out.m[12] = t.x;
        out.m[13] = t.y;
        out.m[14] = t.z;
        out
    }

    #[inline]
    pub fn from_scale(s: Vec3) -> Self {
        Self { m: [s.x, 0.0, 0.0, 0.0, 0.0, s.y, 0.0, 0.0, 0.0, 0.0, s.z, 0.0, 0.0, 0.0, 0.0, 1.0] }
    }

    /// Compose `T * R * S` directly (Three.js `Matrix4.compose`).
    pub fn from_trs(position: Vec3, rotation: Quat, scale: Vec3) -> Self {
        let q = rotation.normalize();
        let (x, y, z, w) = (q.x, q.y, q.z, q.w);
        let (x2, y2, z2) = (x + x, y + y, z + z);
        let (xx, xy, xz) = (x * x2, x * y2, x * z2);
        let (yy, yz, zz) = (y * y2, y * z2, z * z2);
        let (wx, wy, wz) = (w * x2, w * y2, w * z2);
        let (sx, sy, sz) = (scale.x, scale.y, scale.z);
        Self {
            m: [
                (1.0 - (yy + zz)) * sx, (xy + wz) * sx, (xz - wy) * sx, 0.0,
                (xy - wz) * sy, (1.0 - (xx + zz)) * sy, (yz + wx) * sy, 0.0,
                (xz + wy) * sz, (yz - wx) * sz, (1.0 - (xx + yy)) * sz, 0.0,
                position.x, position.y, position.z, 1.0,
            ],
        }
    }

    /// Matrix multiplication `self * rhs`.
    pub fn mul_mat4(&self, rhs: &Self) -> Self {
        let mut out = [0.0_f32; 16];
        for c in 0..4 {
            let b0 = rhs.m[c * 4];
            let b1 = rhs.m[c * 4 + 1];
            let b2 = rhs.m[c * 4 + 2];
            let b3 = rhs.m[c * 4 + 3];
            for r in 0..4 {
                out[c * 4 + r] = self.m[r] * b0
                    + self.m[4 + r] * b1
                    + self.m[8 + r] * b2
                    + self.m[12 + r] * b3;
            }
        }
        Self { m: out }
    }

    /// Transform a 4D column vector `self * v`.
    #[inline]
    pub fn transform_vec4(&self, v: Vec4) -> Vec4 {
        Vec4::new(
            self.m[0] * v.x + self.m[4] * v.y + self.m[8] * v.z + self.m[12] * v.w,
            self.m[1] * v.x + self.m[5] * v.y + self.m[9] * v.z + self.m[13] * v.w,
            self.m[2] * v.x + self.m[6] * v.y + self.m[10] * v.z + self.m[14] * v.w,
            self.m[3] * v.x + self.m[7] * v.y + self.m[11] * v.z + self.m[15] * v.w,
        )
    }

    /// Transform a 3D point (`w = 1.0`) with perspective divide if `w != 1`.
    #[inline]
    pub fn transform_point3(&self, p: Vec3) -> Vec3 {
        let v = self.transform_vec4(Vec4::new(p.x, p.y, p.z, 1.0));
        if fabs(v.w - 1.0) > 1e-6 && fabs(v.w) > 1e-12 {
            let inv_w = 1.0 / v.w;
            Vec3::new(v.x * inv_w, v.y * inv_w, v.z * inv_w)
        } else {
            Vec3::new(v.x, v.y, v.z)
        }
    }

    /// Transform a 3D direction (`w = 0.0`, no translation).
    #[inline]
    pub fn transform_vector3(&self, v: Vec3) -> Vec3 {
        Vec3::new(
            self.m[0] * v.x + self.m[4] * v.y + self.m[8] * v.z,
            self.m[1] * v.x + self.m[5] * v.y + self.m[9] * v.z,
            self.m[2] * v.x + self.m[6] * v.y + self.m[10] * v.z,
        )
    }

    /// Extract translation column.
    // (implemented above as `translation()`)

    /// General 4x4 matrix inverse via 2x2 sub-determinants (adjugate / det).
    pub fn inverse(&self) -> Option<Self> {
        let m = &self.m;
        let c00 = m[0] * m[5] - m[1] * m[4];
        let c01 = m[0] * m[6] - m[2] * m[4];
        let c02 = m[0] * m[7] - m[3] * m[4];
        let c03 = m[1] * m[6] - m[2] * m[5];
        let c04 = m[1] * m[7] - m[3] * m[5];
        let c05 = m[2] * m[7] - m[3] * m[6];

        let c06 = m[8] * m[13] - m[9] * m[12];
        let c07 = m[8] * m[14] - m[10] * m[12];
        let c08 = m[8] * m[15] - m[11] * m[12];
        let c09 = m[9] * m[14] - m[10] * m[13];
        let c10 = m[9] * m[15] - m[11] * m[13];
        let c11 = m[10] * m[15] - m[11] * m[14];

        let det = c00 * c11 - c01 * c10 + c02 * c09 + c03 * c08 - c04 * c07 + c05 * c06;
        if fabs(det) < 1e-12 || !det.is_finite() {
            return None;
        }
        let inv_det = 1.0 / det;

        let out = [
            (m[5] * c11 - m[6] * c10 + m[7] * c09) * inv_det,
            (-m[1] * c11 + m[2] * c10 - m[3] * c09) * inv_det,
            (m[13] * c05 - m[14] * c04 + m[15] * c03) * inv_det,
            (-m[9] * c05 + m[10] * c04 - m[11] * c03) * inv_det,
            (-m[4] * c11 + m[6] * c08 - m[7] * c07) * inv_det,
            (m[0] * c11 - m[2] * c08 + m[3] * c07) * inv_det,
            (-m[12] * c05 + m[14] * c02 - m[15] * c01) * inv_det,
            (m[8] * c05 - m[10] * c02 + m[11] * c01) * inv_det,
            (m[4] * c10 - m[5] * c08 + m[7] * c06) * inv_det,
            (-m[0] * c10 + m[1] * c08 - m[3] * c06) * inv_det,
            (m[12] * c04 - m[13] * c02 + m[15] * c00) * inv_det,
            (-m[8] * c04 + m[9] * c02 - m[11] * c00) * inv_det,
            (-m[4] * c09 + m[5] * c07 - m[6] * c06) * inv_det,
            (m[0] * c09 - m[1] * c07 + m[2] * c06) * inv_det,
            (-m[12] * c03 + m[13] * c01 - m[14] * c00) * inv_det,
            (m[8] * c03 - m[9] * c01 + m[10] * c00) * inv_det,
        ];
        Some(Self { m: out })
    }

    /// Right-handed look-at view matrix (camera looks down `-Z`).
    pub fn look_at_rh(eye: Vec3, target: Vec3, up: Vec3) -> Self {
        let f = target.sub(eye).normalize();
        let mut s = f.cross(up).normalize();
        if s.length_sq() < 1e-10 {
            // Fallback when forward is colinear with up.
            let alt_up = if fabs(f.y) < 0.9 { Vec3::Y } else { Vec3::Z };
            s = f.cross(alt_up).normalize();
        }
        let u = s.cross(f);

        Self {
            m: [
                s.x, u.x, -f.x, 0.0,
                s.y, u.y, -f.y, 0.0,
                s.z, u.z, -f.z, 0.0,
                -s.dot(eye), -u.dot(eye), f.dot(eye), 1.0,
            ],
        }
    }

    /// Right-handed perspective projection for OpenGL / WebGL2 (`z_ndc in [-1, 1]`).
    pub fn perspective_rh_gl(fov_y_radians: f32, aspect: f32, near: f32, far: f32) -> Self {
        let f = 1.0 / tan_f32(fov_y_radians * 0.5);
        let nf = 1.0 / (near - far);
        Self {
            m: [
                f / aspect, 0.0, 0.0, 0.0,
                0.0, f, 0.0, 0.0,
                0.0, 0.0, (far + near) * nf, -1.0,
                0.0, 0.0, (2.0 * far * near) * nf, 0.0,
            ],
        }
    }

    /// Right-handed perspective projection for WebGPU (`z_ndc in [0, 1]`).
    pub fn perspective_rh_wgpu(fov_y_radians: f32, aspect: f32, near: f32, far: f32) -> Self {
        let f = 1.0 / tan_f32(fov_y_radians * 0.5);
        let nf = 1.0 / (near - far);
        Self {
            m: [
                f / aspect, 0.0, 0.0, 0.0,
                0.0, f, 0.0, 0.0,
                0.0, 0.0, far * nf, -1.0,
                0.0, 0.0, (far * near) * nf, 0.0,
            ],
        }
    }

    /// Right-handed orthographic projection for OpenGL / WebGL2 (`z_ndc in [-1, 1]`).
    pub fn orthographic_rh_gl(
        left: f32,
        right: f32,
        bottom: f32,
        top: f32,
        near: f32,
        far: f32,
    ) -> Self {
        let rl = 1.0 / (right - left);
        let tb = 1.0 / (top - bottom);
        let fn_inv = 1.0 / (far - near);
        Self {
            m: [
                2.0 * rl, 0.0, 0.0, 0.0,
                0.0, 2.0 * tb, 0.0, 0.0,
                0.0, 0.0, -2.0 * fn_inv, 0.0,
                -(right + left) * rl, -(top + bottom) * tb, -(far + near) * fn_inv, 1.0,
            ],
        }
    }

    /// Right-handed orthographic projection for WebGPU (`z_ndc in [0, 1]`).
    pub fn orthographic_rh_wgpu(
        left: f32,
        right: f32,
        bottom: f32,
        top: f32,
        near: f32,
        far: f32,
    ) -> Self {
        let rl = 1.0 / (right - left);
        let tb = 1.0 / (top - bottom);
        let fn_inv = 1.0 / (far - near);
        Self {
            m: [
                2.0 * rl, 0.0, 0.0, 0.0,
                0.0, 2.0 * tb, 0.0, 0.0,
                0.0, 0.0, -fn_inv, 0.0,
                -(right + left) * rl, -(top + bottom) * tb, -near * fn_inv, 1.0,
            ],
        }
    }
}

// ============================================================================
// 3. Transform Hierarchy & Scene Graph
// ============================================================================

/// Strongly-typed handle to a node in a [`SceneGraph`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NodeId(pub u32);

/// Local TRS transform (Translation, unit-Quaternion Rotation, Scale).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transform3D {
    pub position: Vec3,
    pub rotation: Quat,
    pub scale: Vec3,
}

impl Transform3D {
    pub const IDENTITY: Self = Self {
        position: Vec3::ZERO,
        rotation: Quat::IDENTITY,
        scale: Vec3::ONE,
    };

    #[inline]
    pub fn from_position(position: Vec3) -> Self {
        Self {
            position,
            ..Self::IDENTITY
        }
    }

    #[inline]
    pub fn from_trs(position: Vec3, rotation: Quat, scale: Vec3) -> Self {
        Self {
            position,
            rotation: rotation.normalize(),
            scale,
        }
    }

    #[inline]
    pub fn to_mat4(&self) -> Mat4 {
        Mat4::from_trs(self.position, self.rotation, self.scale)
    }
}

impl Default for Transform3D {
    fn default() -> Self {
        Self::IDENTITY
    }
}

/// Errors produced by scene graph, skinning, or morph target operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SceneError {
    /// Referenced [`NodeId`] does not exist in the [`SceneGraph`].
    NodeNotFound(NodeId),
    /// Reparenting `child` under `parent` would create a cycle.
    CycleDetected { child: NodeId, parent: NodeId },
    /// Morph target vertex count or weight count does not match base geometry.
    MorphTargetMismatch { expected: usize, actual: usize },
}

impl fmt::Display for SceneError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self)
    }
}

/// A single node in a Three.js / Babylon.js-compatible scene graph.
#[derive(Clone, Debug)]
pub struct SceneNode {
    pub id: NodeId,
    pub name: String,
    pub parent: Option<NodeId>,
    pub children: Vec<NodeId>,
    pub local: Transform3D,
    pub local_matrix: Mat4,
    pub world_matrix: Mat4,
    pub local_dirty: bool,
    pub world_dirty: bool,
    pub visible: bool,
    pub mesh_handle: Option<u32>,
    pub material_handle: Option<u32>,
    pub is_transparent: bool,
    pub render_order: i32,
    pub local_bounds: Option<Aabb>,
}

/// Hierarchical 3D scene graph with dirty-flag world-matrix propagation,
/// cycle refusal, and camera-driven frustum-culled draw queue construction.
#[derive(Clone, Debug, Default)]
pub struct SceneGraph {
    nodes: Vec<SceneNode>,
}

impl SceneGraph {
    pub fn new() -> Self {
        Self { nodes: Vec::new() }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    #[inline]
    pub fn node(&self, id: NodeId) -> Option<&SceneNode> {
        self.nodes.get(id.0 as usize)
    }

    /// Add a new root node to the scene graph.
    pub fn add_node(&mut self, name: impl Into<String>, local: Transform3D) -> NodeId {
        let id = NodeId(self.nodes.len() as u32);
        let local_matrix = local.to_mat4();
        self.nodes.push(SceneNode {
            id,
            name: name.into(),
            parent: None,
            children: Vec::new(),
            local,
            local_matrix,
            world_matrix: local_matrix,
            local_dirty: false,
            world_dirty: true,
            visible: true,
            mesh_handle: None,
            material_handle: None,
            is_transparent: false,
            render_order: 0,
            local_bounds: None,
        });
        id
    }

    /// Add a new node directly attached under `parent`.
    pub fn add_child(
        &mut self,
        parent: NodeId,
        name: impl Into<String>,
        local: Transform3D,
    ) -> Result<NodeId, SceneError> {
        if self.node(parent).is_none() {
            return Err(SceneError::NodeNotFound(parent));
        }
        let child = self.add_node(name, local);
        self.nodes[child.0 as usize].parent = Some(parent);
        self.nodes[parent.0 as usize].children.push(child);
        Ok(child)
    }

    /// Returns `true` if setting `parent` as the parent of `child` would form a cycle.
    fn would_create_cycle(&self, child: NodeId, parent: NodeId) -> bool {
        let mut cursor = Some(parent);
        let mut steps = 0usize;
        let max_steps = self.nodes.len() + 1;
        while let Some(curr) = cursor {
            if curr == child {
                return true;
            }
            steps += 1;
            if steps > max_steps {
                return true;
            }
            cursor = self.nodes.get(curr.0 as usize).and_then(|n| n.parent);
        }
        false
    }

    /// Reparent `child` under `new_parent` (or detach to root if `None`),
    /// rejecting any self-parenting or ancestor cycle.
    pub fn set_parent(
        &mut self,
        child: NodeId,
        new_parent: Option<NodeId>,
    ) -> Result<(), SceneError> {
        if self.node(child).is_none() {
            return Err(SceneError::NodeNotFound(child));
        }
        if let Some(p) = new_parent {
            if self.node(p).is_none() {
                return Err(SceneError::NodeNotFound(p));
            }
            if self.would_create_cycle(child, p) {
                return Err(SceneError::CycleDetected { child, parent: p });
            }
        }

        let old_parent = self.nodes[child.0 as usize].parent;
        if old_parent == new_parent {
            return Ok(());
        }
        if let Some(op) = old_parent {
            self.nodes[op.0 as usize].children.retain(|&c| c != child);
        }
        self.nodes[child.0 as usize].parent = new_parent;
        if let Some(np) = new_parent {
            self.nodes[np.0 as usize].children.push(child);
        }
        self.mark_world_dirty_subtree(child);
        Ok(())
    }

    /// Update a node's local TRS transform and mark its subtree dirty.
    pub fn set_local_transform(
        &mut self,
        id: NodeId,
        local: Transform3D,
    ) -> Result<(), SceneError> {
        let node = self
            .nodes
            .get_mut(id.0 as usize)
            .ok_or(SceneError::NodeNotFound(id))?;
        node.local = local;
        node.local_dirty = true;
        self.mark_world_dirty_subtree(id);
        Ok(())
    }

    pub fn set_position(&mut self, id: NodeId, position: Vec3) -> Result<(), SceneError> {
        let mut t = self.node(id).ok_or(SceneError::NodeNotFound(id))?.local;
        t.position = position;
        self.set_local_transform(id, t)
    }

    pub fn set_rotation(&mut self, id: NodeId, rotation: Quat) -> Result<(), SceneError> {
        let mut t = self.node(id).ok_or(SceneError::NodeNotFound(id))?.local;
        t.rotation = rotation.normalize();
        self.set_local_transform(id, t)
    }

    pub fn set_scale(&mut self, id: NodeId, scale: Vec3) -> Result<(), SceneError> {
        let mut t = self.node(id).ok_or(SceneError::NodeNotFound(id))?.local;
        t.scale = scale;
        self.set_local_transform(id, t)
    }

    pub fn set_visible(&mut self, id: NodeId, visible: bool) -> Result<(), SceneError> {
        let node = self
            .nodes
            .get_mut(id.0 as usize)
            .ok_or(SceneError::NodeNotFound(id))?;
        node.visible = visible;
        Ok(())
    }

    /// Attach a renderable mesh/material and optional local bounding box to `id`.
    pub fn attach_renderable(
        &mut self,
        id: NodeId,
        mesh_handle: u32,
        material_handle: u32,
        is_transparent: bool,
        render_order: i32,
        local_bounds: Option<Aabb>,
    ) -> Result<(), SceneError> {
        let node = self
            .nodes
            .get_mut(id.0 as usize)
            .ok_or(SceneError::NodeNotFound(id))?;
        node.mesh_handle = Some(mesh_handle);
        node.material_handle = Some(material_handle);
        node.is_transparent = is_transparent;
        node.render_order = render_order;
        node.local_bounds = local_bounds;
        Ok(())
    }

    fn mark_world_dirty_subtree(&mut self, root: NodeId) {
        let mut stack = vec![root];
        while let Some(id) = stack.pop() {
            let idx = id.0 as usize;
            if self.nodes[idx].world_dirty && id != root {
                continue;
            }
            self.nodes[idx].world_dirty = true;
            for &child in &self.nodes[idx].children {
                stack.push(child);
            }
        }
    }

    /// Propagate dirty local/world transforms from all roots down the hierarchy.
    ///
    /// Uses an explicit iterative stack (no recursion overflow on deep trees)
    /// and returns the count of nodes whose world matrix was recomputed.
    pub fn update_world_matrices(&mut self) -> usize {
        let mut updated = 0usize;
        let mut stack: Vec<(NodeId, bool)> = Vec::new();

        for i in 0..self.nodes.len() {
            if self.nodes[i].parent.is_none() {
                stack.push((NodeId(i as u32), false));
            }
        }

        while let Some((id, parent_was_updated)) = stack.pop() {
            let idx = id.0 as usize;
            let local_dirty = self.nodes[idx].local_dirty;
            if local_dirty {
                self.nodes[idx].local_matrix = self.nodes[idx].local.to_mat4();
                self.nodes[idx].local_dirty = false;
            }
            let needs_world = self.nodes[idx].world_dirty || local_dirty || parent_was_updated;
            if needs_world {
                let local_m = self.nodes[idx].local_matrix;
                let world_m = match self.nodes[idx].parent {
                    Some(pid) => self.nodes[pid.0 as usize].world_matrix.mul_mat4(&local_m),
                    None => local_m,
                };
                self.nodes[idx].world_matrix = world_m;
                self.nodes[idx].world_dirty = false;
                updated += 1;
            }

            // Push children in reverse so traversal order matches child insertion order.
            let children_len = self.nodes[idx].children.len();
            for c_idx in (0..children_len).rev() {
                let child = self.nodes[idx].children[c_idx];
                stack.push((child, needs_world));
            }
        }

        updated
    }

    #[inline]
    pub fn world_matrix(&self, id: NodeId) -> Option<Mat4> {
        self.node(id).map(|n| n.world_matrix)
    }

    /// Extract visible, frustum-culled renderables sorted into front-to-back
    /// opaque and back-to-front transparent draw lists.
    pub fn build_draw_queue(&mut self, camera: &Camera) -> DrawQueue {
        self.update_world_matrices();
        let frustum = camera.frustum();
        let mut opaque = Vec::new();
        let mut transparent = Vec::new();
        let mut culled_count = 0usize;

        // Propagate effective visibility top-down from roots.
        let mut effective_visible = vec![false; self.nodes.len()];
        let mut stack: Vec<(NodeId, bool)> = Vec::new();
        for i in 0..self.nodes.len() {
            if self.nodes[i].parent.is_none() {
                stack.push((NodeId(i as u32), true));
            }
        }
        while let Some((id, parent_vis)) = stack.pop() {
            let idx = id.0 as usize;
            let vis = parent_vis && self.nodes[idx].visible;
            effective_visible[idx] = vis;
            for &child in &self.nodes[idx].children {
                stack.push((child, vis));
            }
        }

        for (idx, node) in self.nodes.iter().enumerate() {
            let (Some(mesh_handle), Some(material_handle)) =
                (node.mesh_handle, node.material_handle)
            else {
                continue;
            };
            if !effective_visible[idx] {
                culled_count += 1;
                continue;
            }

            let in_frustum = match node.local_bounds {
                Some(aabb) => {
                    let world_aabb = aabb.transform_affine(&node.world_matrix);
                    frustum.intersects_aabb(&world_aabb)
                }
                None => {
                    let pos = node.world_matrix.translation();
                    frustum.contains_point(pos)
                }
            };

            if !in_frustum {
                culled_count += 1;
                continue;
            }

            let world_center = match node.local_bounds {
                Some(aabb) => aabb.transform_affine(&node.world_matrix).center(),
                None => node.world_matrix.translation(),
            };
            let distance_sq = world_center.distance_sq(camera.position);

            let item = DrawItem {
                node_id: node.id,
                mesh_handle,
                material_handle,
                render_order: node.render_order,
                distance_sq,
                world_matrix: node.world_matrix,
                is_transparent: node.is_transparent,
            };
            if node.is_transparent {
                transparent.push(item);
            } else {
                opaque.push(item);
            }
        }

        // Opaque: front-to-back (ascending render_order, ascending distance_sq, then material).
        opaque.sort_by(|a, b| {
            a.render_order
                .cmp(&b.render_order)
                .then_with(|| cmp_f32(a.distance_sq, b.distance_sq))
                .then_with(|| a.material_handle.cmp(&b.material_handle))
                .then_with(|| a.node_id.cmp(&b.node_id))
        });

        // Transparent: back-to-front (ascending render_order, descending distance_sq).
        transparent.sort_by(|a, b| {
            a.render_order
                .cmp(&b.render_order)
                .then_with(|| cmp_f32(b.distance_sq, a.distance_sq))
                .then_with(|| a.node_id.cmp(&b.node_id))
        });

        DrawQueue {
            opaque,
            transparent,
            culled_count,
        }
    }
}

// ============================================================================
// 4. Bounding Volumes, Camera, Gribb-Hartmann Frustum Culling & DrawQueue
// ============================================================================

/// Axis-aligned bounding box.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Aabb {
    pub min: Vec3,
    pub max: Vec3,
}

impl Aabb {
    #[inline]
    pub const fn new(min: Vec3, max: Vec3) -> Self {
        Self { min, max }
    }

    /// Construct an AABB from a slice of 3D points.
    pub fn from_points(points: &[Vec3]) -> Option<Self> {
        let first = *points.first()?;
        let mut min = first;
        let mut max = first;
        for &p in &points[1..] {
            min = min.min(p);
            max = max.max(p);
        }
        Some(Self { min, max })
    }

    #[inline]
    pub fn center(&self) -> Vec3 {
        self.min.add(self.max).scale(0.5)
    }

    #[inline]
    pub fn half_extents(&self) -> Vec3 {
        self.max.sub(self.min).scale(0.5)
    }

    /// Enclosing bounding sphere centered at `self.center()`.
    #[inline]
    pub fn to_bounding_sphere(&self) -> BoundingSphere {
        let c = self.center();
        let r = self.half_extents().length();
        BoundingSphere::new(c, r)
    }

    /// Transform this AABB by an affine 4x4 matrix using Arvo's tight method.
    pub fn transform_affine(&self, m: &Mat4) -> Self {
        let c = self.center();
        let e = self.half_extents();
        let new_center = m.transform_point3(c);

        let rx = fabs(m.m[0]) * e.x + fabs(m.m[4]) * e.y + fabs(m.m[8]) * e.z;
        let ry = fabs(m.m[1]) * e.x + fabs(m.m[5]) * e.y + fabs(m.m[9]) * e.z;
        let rz = fabs(m.m[2]) * e.x + fabs(m.m[6]) * e.y + fabs(m.m[10]) * e.z;
        let new_ext = Vec3::new(rx, ry, rz);

        Self {
            min: new_center.sub(new_ext),
            max: new_center.add(new_ext),
        }
    }
}

/// Bounding sphere in 3D space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BoundingSphere {
    pub center: Vec3,
    pub radius: f32,
}

impl BoundingSphere {
    #[inline]
    pub const fn new(center: Vec3, radius: f32) -> Self {
        Self { center, radius }
    }

    /// Transform this sphere by `m`, scaling the radius by the maximum column scale.
    pub fn transform(&self, m: &Mat4) -> Self {
        let sx = Vec3::new(m.m[0], m.m[1], m.m[2]).length();
        let sy = Vec3::new(m.m[4], m.m[5], m.m[6]).length();
        let sz = Vec3::new(m.m[8], m.m[9], m.m[10]).length();
        let max_s = if sx >= sy && sx >= sz {
            sx
        } else if sy >= sz {
            sy
        } else {
            sz
        };
        Self {
            center: m.transform_point3(self.center),
            radius: self.radius * max_s,
        }
    }
}

/// Normalized plane `dot(normal, p) + d = 0` with `normal` pointing inward.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Plane {
    pub normal: Vec3,
    pub d: f32,
}

impl Plane {
    /// Normalize a Gribb-Hartmann homogeneous plane `(a, b, c, d)`.
    pub fn from_vec4_normalized(v: Vec4) -> Self {
        let len = sqrt_f32(v.x * v.x + v.y * v.y + v.z * v.z);
        if len > 1e-12 {
            let inv = 1.0 / len;
            Self {
                normal: Vec3::new(v.x * inv, v.y * inv, v.z * inv),
                d: v.w * inv,
            }
        } else {
            Self {
                normal: Vec3::Y,
                d: 0.0,
            }
        }
    }

    /// Signed distance from `p` to this plane (`>= 0` is inside the half-space).
    #[inline]
    pub fn signed_distance(&self, p: Vec3) -> f32 {
        self.normal.dot(p) + self.d
    }
}

/// Target clip-space Z convention.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DepthRange {
    /// OpenGL / WebGL2 / Three.js: `z_ndc in [-1, 1]`.
    OpenGl,
    /// WebGPU / Vulkan / D3D12: `z_ndc in [0, 1]`.
    WebGpu,
}

/// Camera projection mode.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Projection {
    Perspective {
        fov_y_radians: f32,
        aspect: f32,
        near: f32,
        far: f32,
    },
    Orthographic {
        left: f32,
        right: f32,
        bottom: f32,
        top: f32,
        near: f32,
        far: f32,
    },
}

/// 3D Camera supporting Perspective and Orthographic projections across
/// OpenGL/WebGL2 and WebGPU clip spaces.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    pub position: Vec3,
    pub target: Vec3,
    pub up: Vec3,
    pub projection: Projection,
    pub depth_range: DepthRange,
}

impl Camera {
    pub fn perspective(
        position: Vec3, target: Vec3, up: Vec3,
        fov_y_radians: f32, aspect: f32, near: f32, far: f32,
    ) -> Self {
        Self {
            position, target, up,
            projection: Projection::Perspective { fov_y_radians, aspect, near, far },
            depth_range: DepthRange::OpenGl,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn orthographic(
        position: Vec3, target: Vec3, up: Vec3,
        left: f32, right: f32, bottom: f32, top: f32, near: f32, far: f32,
    ) -> Self {
        Self {
            position, target, up,
            projection: Projection::Orthographic { left, right, bottom, top, near, far },
            depth_range: DepthRange::OpenGl,
        }
    }

    pub fn with_depth_range(mut self, depth_range: DepthRange) -> Self { self.depth_range = depth_range; self }
    pub fn view_matrix(&self) -> Mat4 { Mat4::look_at_rh(self.position, self.target, self.up) }

    pub fn projection_matrix(&self) -> Mat4 {
        match (self.projection, self.depth_range) {
            (Projection::Perspective { fov_y_radians, aspect, near, far }, DepthRange::OpenGl) => {
                Mat4::perspective_rh_gl(fov_y_radians, aspect, near, far)
            }
            (Projection::Perspective { fov_y_radians, aspect, near, far }, DepthRange::WebGpu) => {
                Mat4::perspective_rh_wgpu(fov_y_radians, aspect, near, far)
            }
            (Projection::Orthographic { left, right, bottom, top, near, far }, DepthRange::OpenGl) => {
                Mat4::orthographic_rh_gl(left, right, bottom, top, near, far)
            }
            (Projection::Orthographic { left, right, bottom, top, near, far }, DepthRange::WebGpu) => {
                Mat4::orthographic_rh_wgpu(left, right, bottom, top, near, far)
            }
        }
    }

    pub fn view_projection_matrix(&self) -> Mat4 {
        self.projection_matrix().mul_mat4(&self.view_matrix())
    }

    pub fn frustum(&self) -> Frustum {
        let vp = self.view_projection_matrix();
        Frustum::from_view_projection(&vp, self.depth_range)
    }

    pub fn near_far(&self) -> (f32, f32) {
        match self.projection {
            Projection::Perspective { near, far, .. }
            | Projection::Orthographic { near, far, .. } => (near, far),
        }
    }
}

/// 6-plane viewing frustum extracted via Gribb-Hartmann from `P * V`.
///
/// Plane order: `[Left, Right, Bottom, Top, Near, Far]`, all normalized with
/// inward-facing normals.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frustum {
    pub planes: [Plane; 6],
}

impl Frustum {
    /// Extract 6 normalized Gribb-Hartmann frustum planes from `vp = P * V`.
    pub fn from_view_projection(vp: &Mat4, depth_range: DepthRange) -> Self {
        let r0 = vp.row(0);
        let r1 = vp.row(1);
        let r2 = vp.row(2);
        let r3 = vp.row(3);

        let left = Plane::from_vec4_normalized(r3.add(r0));
        let right = Plane::from_vec4_normalized(r3.sub(r0));
        let bottom = Plane::from_vec4_normalized(r3.add(r1));
        let top = Plane::from_vec4_normalized(r3.sub(r1));
        let near = match depth_range {
            DepthRange::OpenGl => Plane::from_vec4_normalized(r3.add(r2)),
            DepthRange::WebGpu => Plane::from_vec4_normalized(r2),
        };
        let far = Plane::from_vec4_normalized(r3.sub(r2));

        Self {
            planes: [left, right, bottom, top, near, far],
        }
    }

    #[inline]
    pub fn contains_point(&self, p: Vec3) -> bool {
        for plane in &self.planes {
            if plane.signed_distance(p) < 0.0 {
                return false;
            }
        }
        true
    }

    /// Returns `true` if `sphere` is inside or intersects the frustum.
    #[inline]
    pub fn intersects_sphere(&self, sphere: &BoundingSphere) -> bool {
        for plane in &self.planes {
            if plane.signed_distance(sphere.center) < -sphere.radius {
                return false;
            }
        }
        true
    }

    /// Returns `true` if `aabb` is inside or intersects the frustum (p-vertex test).
    #[inline]
    pub fn intersects_aabb(&self, aabb: &Aabb) -> bool {
        for plane in &self.planes {
            let px = if plane.normal.x >= 0.0 { aabb.max.x } else { aabb.min.x };
            let py = if plane.normal.y >= 0.0 { aabb.max.y } else { aabb.min.y };
            let pz = if plane.normal.z >= 0.0 { aabb.max.z } else { aabb.min.z };
            if plane.signed_distance(Vec3::new(px, py, pz)) < 0.0 {
                return false;
            }
        }
        true
    }
}

/// Single culled and sorted draw item emitted by [`SceneGraph::build_draw_queue`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DrawItem {
    pub node_id: NodeId,
    pub mesh_handle: u32,
    pub material_handle: u32,
    pub render_order: i32,
    pub distance_sq: f32,
    pub world_matrix: Mat4,
    pub is_transparent: bool,
}

/// Frustum-culled draw queues split into opaque (front-to-back) and
/// transparent (back-to-front) passes.
#[derive(Clone, Debug, PartialEq)]
pub struct DrawQueue {
    pub opaque: Vec<DrawItem>,
    pub transparent: Vec<DrawItem>,
    pub culled_count: usize,
}

// ============================================================================
// 5. InstancedMesh Batcher (std140 / WGSL Flat Packing + Per-Instance Culling)
// ============================================================================

/// Per-instance transform, RGBA color, and visibility flag.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InstanceData {
    pub transform: Transform3D,
    pub color: [f32; 4],
    pub visible: bool,
}

impl InstanceData {
    #[inline]
    pub fn new(transform: Transform3D, color: [f32; 4]) -> Self {
        Self {
            transform,
            color,
            visible: true,
        }
    }
}

/// Flat std140 / WGSL-aligned GPU instance buffer.
///
/// Layout per visible instance (20 floats = 80 bytes = 5 × `vec4<f32>`):
/// - floats `0..16`: column-major `Mat4` (4 × `vec4<f32>`)
/// - floats `16..20`: `rgba` instance color (1 × `vec4<f32>`)
#[derive(Clone, Debug, PartialEq)]
pub struct InstanceBuffer {
    pub data: Vec<f32>,
    pub visible_count: usize,
    pub culled_count: usize,
}

impl InstanceBuffer {
    pub const FLOATS_PER_INSTANCE: usize = 20;
    pub const BYTES_PER_INSTANCE: usize = Self::FLOATS_PER_INSTANCE * 4;

    #[inline]
    pub fn byte_len(&self) -> usize {
        self.data.len() * 4
    }
}

/// Three.js `THREE.InstancedMesh`-compatible batcher with per-instance frustum culling.
#[derive(Clone, Debug)]
pub struct InstancedMesh {
    pub mesh_handle: u32,
    pub material_handle: u32,
    pub local_bounds: Aabb,
    pub instances: Vec<InstanceData>,
}

impl InstancedMesh {
    pub fn new(mesh_handle: u32, material_handle: u32, local_bounds: Aabb) -> Self {
        Self {
            mesh_handle,
            material_handle,
            local_bounds,
            instances: Vec::new(),
        }
    }

    pub fn add_instance(&mut self, transform: Transform3D, color: [f32; 4]) -> usize {
        let idx = self.instances.len();
        self.instances.push(InstanceData::new(transform, color));
        idx
    }

    pub fn set_transform_at(&mut self, index: usize, transform: Transform3D) -> bool {
        if let Some(inst) = self.instances.get_mut(index) {
            inst.transform = transform;
            true
        } else {
            false
        }
    }

    pub fn set_color_at(&mut self, index: usize, color: [f32; 4]) -> bool {
        if let Some(inst) = self.instances.get_mut(index) {
            inst.color = color;
            true
        } else {
            false
        }
    }

    pub fn set_visible_at(&mut self, index: usize, visible: bool) -> bool {
        if let Some(inst) = self.instances.get_mut(index) {
            inst.visible = visible;
            true
        } else {
            false
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.instances.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.instances.is_empty()
    }

    /// Frustum-cull instances against `frustum` and pack surviving instances into
    /// a flat std140/WGSL-aligned [`InstanceBuffer`].
    pub fn pack_culled(&self, parent_world: &Mat4, frustum: &Frustum) -> InstanceBuffer {
        let mut data = Vec::with_capacity(self.instances.len() * InstanceBuffer::FLOATS_PER_INSTANCE);
        let mut visible_count = 0usize;
        let mut culled_count = 0usize;

        for inst in &self.instances {
            if !inst.visible {
                culled_count += 1;
                continue;
            }
            let world = parent_world.mul_mat4(&inst.transform.to_mat4());
            let world_aabb = self.local_bounds.transform_affine(&world);
            if !frustum.intersects_aabb(&world_aabb) {
                culled_count += 1;
                continue;
            }
            data.extend_from_slice(&world.m);
            data.extend_from_slice(&inst.color);
            visible_count += 1;
        }

        InstanceBuffer {
            data,
            visible_count,
            culled_count,
        }
    }

    /// Pack all visible instances without frustum culling.
    pub fn pack_all(&self, parent_world: &Mat4) -> InstanceBuffer {
        let mut data = Vec::with_capacity(self.instances.len() * InstanceBuffer::FLOATS_PER_INSTANCE);
        let mut visible_count = 0usize;
        let mut culled_count = 0usize;

        for inst in &self.instances {
            if !inst.visible {
                culled_count += 1;
                continue;
            }
            let world = parent_world.mul_mat4(&inst.transform.to_mat4());
            data.extend_from_slice(&world.m);
            data.extend_from_slice(&inst.color);
            visible_count += 1;
        }

        InstanceBuffer {
            data,
            visible_count,
            culled_count,
        }
    }
}

// ============================================================================
// 6. PBR Light Uniform Packer (std140) & 4-Cascade Shadow Matrix Splits
// ============================================================================

/// Light kind discriminant encoded into the GPU uniform buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum PbrLightKind {
    Directional = 0,
    Point = 1,
    Spot = 2,
}

/// PBR scene light supporting Directional, Point, and Spot types.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PbrLight {
    pub kind: PbrLightKind,
    pub position: Vec3,
    pub direction: Vec3,
    pub color: [f32; 3],
    pub intensity: f32,
    pub range: f32,
    pub inner_cone_cos: f32,
    pub outer_cone_cos: f32,
    pub casts_shadow: bool,
    pub enabled: bool,
}

impl PbrLight {
    pub fn directional(direction: Vec3, color: [f32; 3], intensity: f32, casts_shadow: bool) -> Self {
        Self {
            kind: PbrLightKind::Directional,
            position: Vec3::ZERO,
            direction: direction.normalize(),
            color,
            intensity,
            range: 0.0,
            inner_cone_cos: 1.0,
            outer_cone_cos: 1.0,
            casts_shadow,
            enabled: true,
        }
    }

    pub fn point(position: Vec3, color: [f32; 3], intensity: f32, range: f32) -> Self {
        Self {
            kind: PbrLightKind::Point,
            position,
            direction: Vec3::new(0.0, -1.0, 0.0),
            color,
            intensity,
            range,
            inner_cone_cos: 1.0,
            outer_cone_cos: 1.0,
            casts_shadow: false,
            enabled: true,
        }
    }

    pub fn spot(
        position: Vec3,
        direction: Vec3,
        color: [f32; 3],
        intensity: f32,
        range: f32,
        inner_angle_rad: f32,
        outer_angle_rad: f32,
    ) -> Self {
        let (_, inner_cos) = sin_cos_f32(inner_angle_rad);
        let (_, outer_cos) = sin_cos_f32(outer_angle_rad);
        Self {
            kind: PbrLightKind::Spot,
            position,
            direction: direction.normalize(),
            color,
            intensity,
            range,
            inner_cone_cos: inner_cos,
            outer_cone_cos: outer_cos,
            casts_shadow: false,
            enabled: true,
        }
    }
}

/// std140 / WGSL-aligned GPU buffer containing scene ambient + active PBR lights.
///
/// Memory layout (strict 16-byte `vec4<f32>` alignment):
/// - Header `vec4[0]` (floats `0..4`): `[active_count, dir_count, point_count, spot_count]`
/// - Header `vec4[1]` (floats `4..8`): `[ambient.r, ambient.g, ambient.b, ambient_intensity]`
/// - Per light (16 floats = 64 bytes = 4 × `vec4<f32>`):
///   - `vec4[0]`: `[pos.x, pos.y, pos.z, kind_f32]`
///   - `vec4[1]`: `[dir.x, dir.y, dir.z, range]`
///   - `vec4[2]`: `[color.r, color.g, color.b, intensity]`
///   - `vec4[3]`: `[inner_cone_cos, outer_cone_cos, casts_shadow_f32, 0.0]`
#[derive(Clone, Debug, PartialEq)]
pub struct PackedLightBuffer {
    pub data: Vec<f32>,
    pub active_count: usize,
    pub directional_count: usize,
    pub point_count: usize,
    pub spot_count: usize,
}

impl PackedLightBuffer {
    pub const HEADER_FLOATS: usize = 8;
    pub const FLOATS_PER_LIGHT: usize = 16;
    pub const BYTES_PER_LIGHT: usize = Self::FLOATS_PER_LIGHT * 4;

    #[inline]
    pub fn byte_len(&self) -> usize {
        self.data.len() * 4
    }
}

/// Collection of PBR lights with std140 GPU uniform packing.
#[derive(Clone, Debug)]
pub struct PbrLightList {
    pub ambient_color: [f32; 3],
    pub ambient_intensity: f32,
    pub lights: Vec<PbrLight>,
}

impl Default for PbrLightList {
    fn default() -> Self {
        Self {
            ambient_color: [1.0, 1.0, 1.0],
            ambient_intensity: 0.1,
            lights: Vec::new(),
        }
    }
}

impl PbrLightList {
    pub fn new(ambient_color: [f32; 3], ambient_intensity: f32) -> Self {
        Self {
            ambient_color,
            ambient_intensity,
            lights: Vec::new(),
        }
    }

    pub fn add_light(&mut self, light: PbrLight) -> usize {
        let idx = self.lights.len();
        self.lights.push(light);
        idx
    }

    /// Pack up to `max_lights` enabled lights into a std140/WGSL GPU buffer.
    pub fn pack_std140(&self, max_lights: usize) -> PackedLightBuffer {
        let mut active_count = 0usize;
        let mut directional_count = 0usize;
        let mut point_count = 0usize;
        let mut spot_count = 0usize;

        let cap = self.lights.len().min(max_lights);
        let mut data =
            Vec::with_capacity(PackedLightBuffer::HEADER_FLOATS + cap * PackedLightBuffer::FLOATS_PER_LIGHT);
        // Reserve header (2 x vec4).
        data.resize(PackedLightBuffer::HEADER_FLOATS, 0.0);

        for light in &self.lights {
            if !light.enabled || active_count >= max_lights {
                continue;
            }
            let dir = light.direction.normalize();
            match light.kind {
                PbrLightKind::Directional => directional_count += 1,
                PbrLightKind::Point => point_count += 1,
                PbrLightKind::Spot => spot_count += 1,
            }
            active_count += 1;

            // 4 x vec4<f32> std140 light record: [pos,kind], [dir,range], [rgb,intensity], [cones,shadow,pad]
            data.extend_from_slice(&[
                light.position.x, light.position.y, light.position.z, light.kind as u32 as f32,
                dir.x, dir.y, dir.z, light.range,
                light.color[0], light.color[1], light.color[2], light.intensity,
                light.inner_cone_cos, light.outer_cone_cos, if light.casts_shadow { 1.0 } else { 0.0 }, 0.0,
            ]);
        }

        // Write header vec4[0] & vec4[1].
        data[0..8].copy_from_slice(&[
            active_count as f32, directional_count as f32, point_count as f32, spot_count as f32,
            self.ambient_color[0], self.ambient_color[1], self.ambient_color[2], self.ambient_intensity,
        ]);

        PackedLightBuffer {
            data,
            active_count,
            directional_count,
            point_count,
            spot_count,
        }
    }
}

/// One cascade of a 4-cascade Directional Shadow Map (CSM).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CsmCascade {
    pub split_near: f32,
    pub split_far: f32,
    pub light_view: Mat4,
    pub light_proj: Mat4,
    pub light_view_proj: Mat4,
}

/// Compute 4-cascade shadow split depths and tight light-space orthographic
/// matrices using Zhang's Practical Split Scheme (`lambda in [0, 1]`).
///
/// - `lambda = 0.0` yields purely uniform linear splits.
/// - `lambda = 1.0` yields purely logarithmic splits.
/// - `lambda = 0.5..0.75` is standard for Three.js / Babylon.js CSM.
pub fn compute_csm_splits(
    camera: &Camera,
    light_direction: Vec3,
    lambda: f32,
    z_padding: f32,
) -> [CsmCascade; 4] {
    let (cam_near, cam_far) = camera.near_far();
    let near = if cam_near > 1e-4 { cam_near } else { 1e-4 };
    let far = if cam_far > near + 1e-3 {
        cam_far
    } else {
        near + 1.0
    };
    let l = clamp_f32(lambda, 0.0, 1.0);
    let ratio = far / near;

    let mut splits = [0.0_f32; 5];
    splits[0] = near;
    for i in 1..4 {
        let p = (i as f32) / 4.0;
        let c_log = near * pow_f32(ratio, p);
        let c_uni = near + (far - near) * p;
        splits[i] = l * c_log + (1.0 - l) * c_uni;
    }
    splits[4] = far;

    let light_dir = light_direction.normalize();
    let light_dir = if light_dir.length_sq() > 1e-6 {
        light_dir
    } else {
        Vec3::new(0.0, -1.0, 0.0)
    };
    let up = if fabs(light_dir.y) > 0.95 {
        Vec3::Z
    } else {
        Vec3::Y
    };

    let view = camera.view_matrix();
    let (ndc_near, ndc_far) = match camera.depth_range {
        DepthRange::OpenGl => (-1.0_f32, 1.0_f32),
        DepthRange::WebGpu => (0.0_f32, 1.0_f32),
    };

    let mut cascades = [CsmCascade {
        split_near: near,
        split_far: far,
        light_view: Mat4::IDENTITY,
        light_proj: Mat4::IDENTITY,
        light_view_proj: Mat4::IDENTITY,
    }; 4];

    for c in 0..4 {
        let s_near = splits[c];
        let s_far = splits[c + 1];

        // Build sub-frustum projection matching camera type.
        let sub_proj = match (camera.projection, camera.depth_range) {
            (Projection::Perspective { fov_y_radians, aspect, .. }, DepthRange::OpenGl) => {
                Mat4::perspective_rh_gl(fov_y_radians, aspect, s_near, s_far)
            }
            (Projection::Perspective { fov_y_radians, aspect, .. }, DepthRange::WebGpu) => {
                Mat4::perspective_rh_wgpu(fov_y_radians, aspect, s_near, s_far)
            }
            (Projection::Orthographic { left, right, bottom, top, .. }, DepthRange::OpenGl) => {
                Mat4::orthographic_rh_gl(left, right, bottom, top, s_near, s_far)
            }
            (Projection::Orthographic { left, right, bottom, top, .. }, DepthRange::WebGpu) => {
                Mat4::orthographic_rh_wgpu(left, right, bottom, top, s_near, s_far)
            }
        };

        let inv_vp = sub_proj
            .mul_mat4(&view)
            .inverse()
            .unwrap_or(Mat4::IDENTITY);

        let mut corners = [Vec3::ZERO; 8];
        let mut center = Vec3::ZERO;
        let mut k = 0usize;
        for &z in &[ndc_near, ndc_far] {
            for &y in &[-1.0_f32, 1.0_f32] {
                for &x in &[-1.0_f32, 1.0_f32] {
                    let wp = inv_vp.transform_point3(Vec3::new(x, y, z));
                    corners[k] = wp;
                    center = center.add(wp);
                    k += 1;
                }
            }
        }
        center = center.scale(1.0 / 8.0);

        let light_eye = center.sub(light_dir.scale(1.0));
        let light_view = Mat4::look_at_rh(light_eye, center, up);

        let mut min_x = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        let mut min_z = f32::INFINITY;
        let mut max_z = f32::NEG_INFINITY;

        for &corner in &corners {
            let ls = light_view.transform_point3(corner);
            min_x = min_x.min(ls.x); max_x = max_x.max(ls.x);
            min_y = min_y.min(ls.y); max_y = max_y.max(ls.y);
            min_z = min_z.min(ls.z); max_z = max_z.max(ls.z);
        }

        // In right-handed light view space, camera looks down -Z, so depth is -z.
        let pad = if z_padding > 0.0 { z_padding } else { 0.0 };
        let ortho_near = -max_z - pad;
        let ortho_far = -min_z + pad;

        let light_proj = match camera.depth_range {
            DepthRange::OpenGl => {
                Mat4::orthographic_rh_gl(min_x, max_x, min_y, max_y, ortho_near, ortho_far)
            }
            DepthRange::WebGpu => {
                Mat4::orthographic_rh_wgpu(min_x, max_x, min_y, max_y, ortho_near, ortho_far)
            }
        };
        let light_view_proj = light_proj.mul_mat4(&light_view);

        cascades[c] = CsmCascade {
            split_near: s_near,
            split_far: s_far,
            light_view,
            light_proj,
            light_view_proj,
        };
    }

    cascades
}

// ============================================================================
// 7. Skeletal Skinning & Morph Targets
// ============================================================================

/// A single joint/bone in a [`Skeleton`], binding a scene node to its
/// inverse bind-pose matrix (`IBM`).
#[derive(Clone, Debug, PartialEq)]
pub struct Bone {
    pub name: String,
    pub node_id: NodeId,
    pub inverse_bind_matrix: Mat4,
}

impl Bone {
    pub fn new(name: impl Into<String>, node_id: NodeId, inverse_bind_matrix: Mat4) -> Self {
        Self {
            name: name.into(),
            node_id,
            inverse_bind_matrix,
        }
    }
}

/// glTF 2.0 / Three.js-compatible skinning skeleton.
#[derive(Clone, Debug, Default)]
pub struct Skeleton {
    pub bones: Vec<Bone>,
}

impl Skeleton {
    pub fn new(bones: Vec<Bone>) -> Self {
        Self { bones }
    }

    /// Compute the joint matrix palette (`world_bone * inverse_bind_matrix`).
    pub fn compute_skin_matrices(&self, graph: &mut SceneGraph) -> Result<Vec<Mat4>, SceneError> {
        compute_skin_matrices(self, graph)
    }
}

/// Compute the GPU skinning matrix palette `world_bone * inverse_bind_matrix`
/// for every bone in `skeleton`.
pub fn compute_skin_matrices(
    skeleton: &Skeleton,
    graph: &mut SceneGraph,
) -> Result<Vec<Mat4>, SceneError> {
    graph.update_world_matrices();
    let mut palette = Vec::with_capacity(skeleton.bones.len());
    for bone in &skeleton.bones {
        let world = graph
            .world_matrix(bone.node_id)
            .ok_or(SceneError::NodeNotFound(bone.node_id))?;
        palette.push(world.mul_mat4(&bone.inverse_bind_matrix));
    }
    Ok(palette)
}

/// Pack a skinning matrix palette into a flat std140/WGSL `Vec<f32>` (16 floats/bone).
pub fn pack_skin_matrices_std140(palette: &[Mat4]) -> Vec<f32> {
    let mut out = Vec::with_capacity(palette.len() * 16);
    for m in palette {
        out.extend_from_slice(&m.m);
    }
    out
}

/// Apply 4-bone linear blend skinning (LBS) to a vertex position and normal.
pub fn skin_vertex(
    position: Vec3,
    normal: Vec3,
    joints: [u16; 4],
    weights: [f32; 4],
    palette: &[Mat4],
) -> (Vec3, Vec3) {
    let mut out_pos = Vec3::ZERO;
    let mut out_nrm = Vec3::ZERO;
    for i in 0..4 {
        let w = weights[i];
        if w == 0.0 {
            continue;
        }
        let j = joints[i] as usize;
        if let Some(m) = palette.get(j) {
            out_pos = out_pos.add(m.transform_point3(position).scale(w));
            out_nrm = out_nrm.add(m.transform_vector3(normal).scale(w));
        }
    }
    (out_pos, out_nrm.normalize())
}

/// Single morph target (blend shape) storing per-vertex position and optional normal deltas.
#[derive(Clone, Debug, PartialEq)]
pub struct MorphTarget {
    pub name: String,
    pub position_deltas: Vec<[f32; 3]>,
    pub normal_deltas: Option<Vec<[f32; 3]>>,
}

impl MorphTarget {
    pub fn new(
        name: impl Into<String>,
        position_deltas: Vec<[f32; 3]>,
        normal_deltas: Option<Vec<[f32; 3]>>,
    ) -> Self {
        Self {
            name: name.into(),
            position_deltas,
            normal_deltas,
        }
    }
}

/// Blend weighted morph target position and normal deltas onto base mesh geometry.
pub fn blend_morph_targets(
    base_positions: &[[f32; 3]],
    base_normals: Option<&[[f32; 3]]>,
    targets: &[MorphTarget],
    weights: &[f32],
) -> Result<(Vec<[f32; 3]>, Option<Vec<[f32; 3]>>), SceneError> {
    if targets.len() != weights.len() {
        return Err(SceneError::MorphTargetMismatch {
            expected: targets.len(),
            actual: weights.len(),
        });
    }
    let vert_count = base_positions.len();
    if let Some(normals) = base_normals {
        if normals.len() != vert_count {
            return Err(SceneError::MorphTargetMismatch {
                expected: vert_count,
                actual: normals.len(),
            });
        }
    }
    for t in targets {
        if t.position_deltas.len() != vert_count {
            return Err(SceneError::MorphTargetMismatch {
                expected: vert_count,
                actual: t.position_deltas.len(),
            });
        }
        if let Some(nd) = &t.normal_deltas {
            if nd.len() != vert_count {
                return Err(SceneError::MorphTargetMismatch {
                    expected: vert_count,
                    actual: nd.len(),
                });
            }
        }
    }

    let mut out_pos = base_positions.to_vec();
    let mut out_nrm = base_normals.map(|n| n.to_vec());

    for (target, &w) in targets.iter().zip(weights.iter()) {
        if fabs(w) < 1e-12 {
            continue;
        }
        for (dst, delta) in out_pos.iter_mut().zip(target.position_deltas.iter()) {
            dst[0] += delta[0] * w;
            dst[1] += delta[1] * w;
            dst[2] += delta[2] * w;
        }
        if let (Some(dst_nrms), Some(nrm_deltas)) = (out_nrm.as_mut(), target.normal_deltas.as_ref())
        {
            for (dst, delta) in dst_nrms.iter_mut().zip(nrm_deltas.iter()) {
                dst[0] += delta[0] * w;
                dst[1] += delta[1] * w;
                dst[2] += delta[2] * w;
            }
        }
    }

    if let Some(dst_nrms) = out_nrm.as_mut() {
        for n in dst_nrms.iter_mut() {
            let v = Vec3::from_array(*n).normalize();
            *n = v.to_array();
        }
    }

    Ok((out_pos, out_nrm))
}

// ============================================================================
// 8. Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn approx_eq(a: f32, b: f32, eps: f32) -> bool {
        fabs(a - b) <= eps
    }

    fn vec3_approx_eq(a: Vec3, b: Vec3, eps: f32) -> bool {
        approx_eq(a.x, b.x, eps) && approx_eq(a.y, b.y, eps) && approx_eq(a.z, b.z, eps)
    }

    #[test]
    fn test_parent_child_world_matrix_propagation_and_dirty_flags() {
        let mut graph = SceneGraph::new();
        let root = graph.add_node("root", Transform3D::from_position(Vec3::new(10.0, 0.0, 0.0)));
        let child = graph
            .add_child(
                root,
                "child",
                Transform3D::from_trs(
                    Vec3::new(0.0, 5.0, 0.0),
                    Quat::from_axis_angle(Vec3::Z, FRAC_PI_2),
                    Vec3::new(2.0, 2.0, 2.0),
                ),
            )
            .unwrap();
        let leaf = graph
            .add_child(child, "leaf", Transform3D::from_position(Vec3::new(1.0, 0.0, 0.0)))
            .unwrap();

        let updated = graph.update_world_matrices();
        assert_eq!(updated, 3);

        // Second pass with no dirty transforms must do zero work.
        assert_eq!(graph.update_world_matrices(), 0);

        // Leaf local (1,0,0) -> scaled by 2 -> (2,0,0) -> rotated +90 deg around Z -> (0,2,0)
        // -> child offset (0,5,0) -> (0,7,0) -> root offset (10,0,0) -> (10,7,0).
        let leaf_pos = graph.world_matrix(leaf).unwrap().translation();
        assert!(vec3_approx_eq(leaf_pos, Vec3::new(10.0, 7.0, 0.0), 1e-4));

        // Mutating child marks child + leaf dirty (not root).
        graph.set_position(child, Vec3::new(0.0, 10.0, 0.0)).unwrap();
        let updated2 = graph.update_world_matrices();
        assert_eq!(updated2, 2);
        let leaf_pos2 = graph.world_matrix(leaf).unwrap().translation();
        assert!(vec3_approx_eq(leaf_pos2, Vec3::new(10.0, 12.0, 0.0), 1e-4));
    }

    #[test]
    fn test_scene_graph_cycle_rejection() {
        let mut graph = SceneGraph::new();
        let a = graph.add_node("a", Transform3D::IDENTITY);
        let b = graph.add_child(a, "b", Transform3D::IDENTITY).unwrap();
        let c = graph.add_child(b, "c", Transform3D::IDENTITY).unwrap();

        // Self-parenting must fail.
        assert_eq!(
            graph.set_parent(a, Some(a)),
            Err(SceneError::CycleDetected { child: a, parent: a })
        );
        // Reparenting ancestor `a` under descendant `c` must fail.
        assert_eq!(
            graph.set_parent(a, Some(c)),
            Err(SceneError::CycleDetected { child: a, parent: c })
        );
        // Valid reparenting (`c` -> `a`) must succeed.
        assert!(graph.set_parent(c, Some(a)).is_ok());
        assert_eq!(graph.node(c).unwrap().parent, Some(a));
    }

    #[test]
    fn test_perspective_frustum_culling_spheres_and_aabbs() {
        let cam = Camera::perspective(
            Vec3::new(0.0, 0.0, 10.0),
            Vec3::ZERO,
            Vec3::Y,
            PI / 3.0,
            16.0 / 9.0,
            1.0,
            100.0,
        );
        let frustum = cam.frustum();

        // Verify all 6 plane normals are unit length.
        for p in &frustum.planes {
            assert!(approx_eq(p.normal.length(), 1.0, 1e-4));
        }

        // Inside origin sphere & AABB.
        assert!(frustum.intersects_sphere(&BoundingSphere::new(Vec3::ZERO, 1.0)));
        assert!(frustum.intersects_aabb(&Aabb::new(Vec3::new(-1.0, -1.0, -1.0), Vec3::ONE)));

        // Behind camera (z = 20, camera at z = 10 looking toward -Z).
        assert!(!frustum.intersects_sphere(&BoundingSphere::new(Vec3::new(0.0, 0.0, 20.0), 1.0)));
        assert!(!frustum.intersects_aabb(&Aabb::new(
            Vec3::new(-1.0, -1.0, 15.0),
            Vec3::new(1.0, 1.0, 17.0),
        )));

        // Beyond far plane (z = -120; far is at z = 10 - 100 = -90).
        assert!(!frustum.intersects_sphere(&BoundingSphere::new(Vec3::new(0.0, 0.0, -120.0), 2.0)));

        // Far off to the right outside FOV.
        assert!(!frustum.intersects_aabb(&Aabb::new(
            Vec3::new(50.0, -1.0, -1.0),
            Vec3::new(52.0, 1.0, 1.0),
        )));

        // Intersecting the near plane (camera z = 10, near = 1 -> near plane at z = 9).
        assert!(frustum.intersects_sphere(&BoundingSphere::new(Vec3::new(0.0, 0.0, 9.5), 1.0)));
        assert!(!frustum.intersects_sphere(&BoundingSphere::new(Vec3::new(0.0, 0.0, 9.5), 0.2)));
    }

    #[test]
    fn test_orthographic_and_webgpu_depth_range_frustum() {
        let cam_gl = Camera::orthographic(
            Vec3::new(0.0, 0.0, 10.0),
            Vec3::ZERO,
            Vec3::Y,
            -5.0,
            5.0,
            -5.0,
            5.0,
            1.0,
            20.0,
        );
        let cam_wgpu = cam_gl.with_depth_range(DepthRange::WebGpu);

        let f_gl = cam_gl.frustum();
        let f_wgpu = cam_wgpu.frustum();

        let inside = BoundingSphere::new(Vec3::new(4.5, 0.0, 0.0), 0.25);
        let outside_x = BoundingSphere::new(Vec3::new(7.0, 0.0, 0.0), 0.5);
        let outside_near = BoundingSphere::new(Vec3::new(0.0, 0.0, 9.8), 0.1);
        let outside_far = BoundingSphere::new(Vec3::new(0.0, 0.0, -12.0), 0.5);

        for f in &[f_gl, f_wgpu] {
            assert!(f.intersects_sphere(&inside));
            assert!(!f.intersects_sphere(&outside_x));
            assert!(!f.intersects_sphere(&outside_near));
            assert!(!f.intersects_sphere(&outside_far));
        }
    }

    #[test]
    fn test_draw_queue_sorting_opaque_front_to_back_and_transparent_back_to_front() {
        let mut graph = SceneGraph::new();
        let unit_aabb = Aabb::new(Vec3::new(-0.5, -0.5, -0.5), Vec3::new(0.5, 0.5, 0.5));

        let cam = Camera::perspective(
            Vec3::new(0.0, 0.0, 10.0),
            Vec3::ZERO,
            Vec3::Y,
            PI / 3.0,
            1.0,
            0.5,
            100.0,
        );

        let op_far = graph.add_node("op_far", Transform3D::from_position(Vec3::new(0.0, 0.0, -10.0)));
        let op_near = graph.add_node("op_near", Transform3D::from_position(Vec3::new(0.0, 0.0, 5.0)));
        let op_mid = graph.add_node("op_mid", Transform3D::from_position(Vec3::new(0.0, 0.0, 0.0)));
        let tr_near = graph.add_node("tr_near", Transform3D::from_position(Vec3::new(0.0, 0.0, 4.0)));
        let tr_far = graph.add_node("tr_far", Transform3D::from_position(Vec3::new(0.0, 0.0, -8.0)));
        let culled = graph.add_node("culled", Transform3D::from_position(Vec3::new(0.0, 0.0, 50.0)));

        graph.attach_renderable(op_far, 1, 1, false, 0, Some(unit_aabb)).unwrap();
        graph.attach_renderable(op_near, 2, 1, false, 0, Some(unit_aabb)).unwrap();
        graph.attach_renderable(op_mid, 3, 1, false, 0, Some(unit_aabb)).unwrap();
        graph.attach_renderable(tr_near, 4, 2, true, 0, Some(unit_aabb)).unwrap();
        graph.attach_renderable(tr_far, 5, 2, true, 0, Some(unit_aabb)).unwrap();
        graph.attach_renderable(culled, 6, 1, false, 0, Some(unit_aabb)).unwrap();

        let queue = graph.build_draw_queue(&cam);
        assert_eq!(queue.culled_count, 1);
        assert_eq!(queue.opaque.len(), 3);
        assert_eq!(queue.transparent.len(), 2);

        // Opaque must be sorted front-to-back: op_near (d=5), op_mid (d=10), op_far (d=20).
        assert_eq!(queue.opaque[0].node_id, op_near);
        assert_eq!(queue.opaque[1].node_id, op_mid);
        assert_eq!(queue.opaque[2].node_id, op_far);

        // Transparent must be sorted back-to-front: tr_far (d=18), tr_near (d=6).
        assert_eq!(queue.transparent[0].node_id, tr_far);
        assert_eq!(queue.transparent[1].node_id, tr_near);
    }

    #[test]
    fn test_instanced_mesh_frustum_culling_and_std140_packing() {
        let cam = Camera::perspective(
            Vec3::new(0.0, 0.0, 10.0),
            Vec3::ZERO,
            Vec3::Y,
            PI / 3.0,
            1.0,
            0.5,
            50.0,
        );
        let frustum = cam.frustum();
        let bounds = Aabb::new(Vec3::new(-0.5, -0.5, -0.5), Vec3::new(0.5, 0.5, 0.5));
        let mut inst = InstancedMesh::new(10, 20, bounds);

        // Visible inside frustum.
        inst.add_instance(Transform3D::from_position(Vec3::new(0.0, 0.0, 0.0)), [1.0, 0.0, 0.0, 1.0]);
        inst.add_instance(Transform3D::from_position(Vec3::new(1.0, 1.0, -5.0)), [0.0, 1.0, 0.0, 0.5]);
        // Behind camera -> culled.
        inst.add_instance(Transform3D::from_position(Vec3::new(0.0, 0.0, 30.0)), [0.0, 0.0, 1.0, 1.0]);
        // Explicitly hidden -> culled.
        let hidden_idx = inst.add_instance(Transform3D::IDENTITY, [1.0, 1.0, 1.0, 1.0]);
        assert!(inst.set_visible_at(hidden_idx, false));

        let buf = inst.pack_culled(&Mat4::IDENTITY, &frustum);
        assert_eq!(buf.visible_count, 2);
        assert_eq!(buf.culled_count, 2);
        assert_eq!(buf.data.len(), 2 * InstanceBuffer::FLOATS_PER_INSTANCE);
        assert_eq!(buf.byte_len(), 2 * InstanceBuffer::BYTES_PER_INSTANCE);
        // Verify 16-byte std140 alignment.
        assert_eq!(buf.byte_len() % 16, 0);
        // Check second instance translation & RGBA color.
        let base = InstanceBuffer::FLOATS_PER_INSTANCE;
        assert!(approx_eq(buf.data[base + 12], 1.0, 1e-5));
        assert!(approx_eq(buf.data[base + 13], 1.0, 1e-5));
        assert!(approx_eq(buf.data[base + 14], -5.0, 1e-5));
        assert_eq!(&buf.data[base + 16..base + 20], &[0.0, 1.0, 0.0, 0.5]);
    }

    #[test]
    fn test_pbr_light_std140_packing() {
        let mut list = PbrLightList::new([0.2, 0.3, 0.4], 0.25);
        list.add_light(PbrLight::directional(Vec3::new(0.0, -1.0, -1.0), [1.0, 0.95, 0.9], 3.0, true));
        list.add_light(PbrLight::point(Vec3::new(2.0, 4.0, 6.0), [0.5, 0.8, 1.0], 10.0, 25.0));
        let mut disabled = PbrLight::point(Vec3::ZERO, [1.0, 0.0, 0.0], 5.0, 10.0);
        disabled.enabled = false;
        list.add_light(disabled);
        list.add_light(PbrLight::spot(
            Vec3::new(-3.0, 5.0, 1.0),
            Vec3::new(0.0, -1.0, 0.0),
            [1.0, 1.0, 0.5],
            8.0,
            40.0,
            PI / 8.0,
            PI / 4.0,
        ));

        let packed = list.pack_std140(16);
        assert_eq!(packed.active_count, 3);
        assert_eq!(packed.directional_count, 1);
        assert_eq!(packed.point_count, 1);
        assert_eq!(packed.spot_count, 1);
        assert_eq!(
            packed.data.len(),
            PackedLightBuffer::HEADER_FLOATS + 3 * PackedLightBuffer::FLOATS_PER_LIGHT
        );
        assert_eq!(packed.byte_len() % 16, 0);

        // Header checks.
        assert_eq!(packed.data[0], 3.0);
        assert_eq!(packed.data[1], 1.0);
        assert_eq!(packed.data[2], 1.0);
        assert_eq!(packed.data[3], 1.0);
        assert_eq!(&packed.data[4..8], &[0.2, 0.3, 0.4, 0.25]);

        // Directional light shadow flag & normalized direction.
        let l0 = PackedLightBuffer::HEADER_FLOATS;
        assert_eq!(packed.data[l0 + 3], PbrLightKind::Directional as u32 as f32);
        let dir0 = Vec3::new(packed.data[l0 + 4], packed.data[l0 + 5], packed.data[l0 + 6]);
        assert!(approx_eq(dir0.length(), 1.0, 1e-4));
        assert_eq!(packed.data[l0 + 14], 1.0);

        // Spot light inner_cone_cos > outer_cone_cos.
        let l2 = PackedLightBuffer::HEADER_FLOATS + 2 * PackedLightBuffer::FLOATS_PER_LIGHT;
        assert_eq!(packed.data[l2 + 3], PbrLightKind::Spot as u32 as f32);
        assert!(packed.data[l2 + 12] > packed.data[l2 + 13]);
    }

    #[test]
    fn test_csm_shadow_split_monotonicity_and_containment() {
        let cam = Camera::perspective(
            Vec3::new(0.0, 5.0, 20.0),
            Vec3::ZERO,
            Vec3::Y,
            PI / 3.0,
            16.0 / 9.0,
            0.5,
            200.0,
        );
        let cascades = compute_csm_splits(&cam, Vec3::new(-0.4, -1.0, -0.3), 0.65, 10.0);

        // Strict monotonicity and contiguous split intervals covering [near, far].
        assert!(approx_eq(cascades[0].split_near, 0.5, 1e-4));
        assert!(approx_eq(cascades[3].split_far, 200.0, 1e-3));
        for i in 0..4 {
            assert!(cascades[i].split_near < cascades[i].split_far);
            if i + 1 < 4 {
                assert!(approx_eq(cascades[i].split_far, cascades[i + 1].split_near, 1e-5));
            }
            // Every matrix element must be finite.
            for &v in cascades[i].light_view_proj.as_slice() {
                assert!(v.is_finite());
            }
        }
        // Logarithmic bias means first cascade is much shorter than the last cascade.
        let len0 = cascades[0].split_far - cascades[0].split_near;
        let len3 = cascades[3].split_far - cascades[3].split_near;
        assert!(len0 < len3);
    }

    #[test]
    fn test_skeletal_skinning_palette_and_vertex_lbs() {
        let mut graph = SceneGraph::new();
        // Bind pose: root at (0,0,0), arm at (2,0,0) in world space.
        let root = graph.add_node("root", Transform3D::IDENTITY);
        let arm = graph
            .add_child(root, "arm", Transform3D::from_position(Vec3::new(2.0, 0.0, 0.0)))
            .unwrap();
        graph.update_world_matrices();

        let ibm_root = graph.world_matrix(root).unwrap().inverse().unwrap();
        let ibm_arm = graph.world_matrix(arm).unwrap().inverse().unwrap();
        let skeleton = Skeleton::new(vec![
            Bone::new("root", root, ibm_root),
            Bone::new("arm", arm, ibm_arm),
        ]);

        // At bind pose, all skin matrices must be identity.
        let bind_palette = compute_skin_matrices(&skeleton, &mut graph).unwrap();
        for m in &bind_palette {
            for i in 0..16 {
                assert!(approx_eq(m.m[i], Mat4::IDENTITY.m[i], 1e-5));
            }
        }

        // Rotate arm +90 deg around Z at (2,0,0).
        graph
            .set_rotation(arm, Quat::from_axis_angle(Vec3::Z, FRAC_PI_2))
            .unwrap();
        let posed = compute_skin_matrices(&skeleton, &mut graph).unwrap();

        // A vertex at (3,0,0) bound 100% to `arm` (1 unit along +X from joint at (2,0,0))
        // should rotate to (2,1,0) and its normal (1,0,0) should rotate to (0,1,0).
        let (skinned_p, skinned_n) = skin_vertex(
            Vec3::new(3.0, 0.0, 0.0),
            Vec3::X,
            [1, 0, 0, 0],
            [1.0, 0.0, 0.0, 0.0],
            &posed,
        );
        assert!(vec3_approx_eq(skinned_p, Vec3::new(2.0, 1.0, 0.0), 1e-4));
        assert!(vec3_approx_eq(skinned_n, Vec3::Y, 1e-4));

        // Flat std140 packing produces 16 floats per bone.
        let flat = pack_skin_matrices_std140(&posed);
        assert_eq!(flat.len(), 32);
    }

    #[test]
    fn test_morph_target_blending_positions_normals_and_validation() {
        let base_pos = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]];
        let base_nrm = [[0.0, 1.0, 0.0], [0.0, 1.0, 0.0]];

        let t0 = MorphTarget::new(
            "smile",
            vec![[0.0, 2.0, 0.0], [0.0, 4.0, 0.0]],
            Some(vec![[1.0, 0.0, 0.0], [0.0, 0.0, 1.0]]),
        );
        let t1 = MorphTarget::new("blink", vec![[0.0, 0.0, 10.0], [0.0, 0.0, -10.0]], None);

        let (pos, nrm) =
            blend_morph_targets(&base_pos, Some(&base_nrm), &[t0.clone(), t1.clone()], &[0.5, 0.25])
                .unwrap();
        let nrm = nrm.unwrap();

        // Vertex 0: (0, 0, 0) + 0.5*(0, 2, 0) + 0.25*(0, 0, 10) = (0, 1, 2.5)
        assert!(vec3_approx_eq(Vec3::from_array(pos[0]), Vec3::new(0.0, 1.0, 2.5), 1e-5));
        // Vertex 1: (1, 0, 0) + 0.5*(0, 4, 0) + 0.25*(0, 0, -10) = (1, 2, -2.5)
        assert!(vec3_approx_eq(Vec3::from_array(pos[1]), Vec3::new(1.0, 2.0, -2.5), 1e-5));

        // Normals must be re-normalized unit vectors.
        let expected_n0 = Vec3::new(0.5, 1.0, 0.0).normalize();
        assert!(vec3_approx_eq(Vec3::from_array(nrm[0]), expected_n0, 1e-5));
        assert!(approx_eq(Vec3::from_array(nrm[1]).length(), 1.0, 1e-5));

        // Mismatched weights length must error cleanly.
        assert_eq!(
            blend_morph_targets(&base_pos, Some(&base_nrm), &[t0, t1], &[0.5]),
            Err(SceneError::MorphTargetMismatch {
                expected: 2,
                actual: 1
            })
        );
    }

    #[test]
    fn test_mat4_inverse_and_quat_rotation_precision() {
        let t = Transform3D::from_trs(
            Vec3::new(-3.5, 7.25, 1.5),
            Quat::from_euler_xyz(0.4, -0.7, 1.1),
            Vec3::new(1.5, 2.0, 0.75),
        );
        let m = t.to_mat4();
        let inv = m.inverse().expect("invertible TRS matrix");
        let prod = m.mul_mat4(&inv);
        for i in 0..16 {
            assert!(approx_eq(prod.m[i], Mat4::IDENTITY.m[i], 1e-4));
        }

        // Quat rotation matches matrix rotation for unit scale.
        let q = Quat::from_axis_angle(Vec3::new(1.0, 1.0, 1.0), 1.23);
        let v = Vec3::new(2.0, -3.0, 5.0);
        let rv_q = q.rotate_vec3(v);
        let rv_m = Mat4::from_trs(Vec3::ZERO, q, Vec3::ONE).transform_vector3(v);
        assert!(vec3_approx_eq(rv_q, rv_m, 1e-4));
    }

    #[test]
    fn test_visibility_inheritance_culls_entire_subtree() {
        let mut graph = SceneGraph::new();
        let unit_aabb = Aabb::new(Vec3::new(-0.5, -0.5, -0.5), Vec3::new(0.5, 0.5, 0.5));
        let cam = Camera::perspective(
            Vec3::new(0.0, 0.0, 10.0),
            Vec3::ZERO,
            Vec3::Y,
            PI / 3.0,
            1.0,
            0.5,
            100.0,
        );

        let group = graph.add_node("group", Transform3D::IDENTITY);
        let child = graph.add_child(group, "child", Transform3D::IDENTITY).unwrap();
        graph.attach_renderable(child, 1, 1, false, 0, Some(unit_aabb)).unwrap();

        assert_eq!(graph.build_draw_queue(&cam).opaque.len(), 1);
        graph.set_visible(group, false).unwrap();
        let q = graph.build_draw_queue(&cam);
        assert_eq!(q.opaque.len(), 0);
        assert_eq!(q.culled_count, 1);
    }
}
