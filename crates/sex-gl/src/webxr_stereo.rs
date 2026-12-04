// SPDX-License-Identifier: GPL-3.0-only
//! Pure-Rust WebXR Device API Core: Stereo Frustum, 6-DoF Pose, Fixed-Foveated
//! Rendering, and 25-Joint Hand & Controller Tracking (`#![no_std]` + `alloc`).
//!
//! Provides a deterministic, dependency-free WebXR runtime foundation for
//! Kaleidoscope's software and GPU WebGL/WebGPU renderers:
//! - **Session & Reference Spaces**:
//!   - [`XrSession`], [`XrSessionMode`] (`Inline`, `ImmersiveVr`, `ImmersiveAr`),
//!     [`XrReferenceSpace`] (`Viewer`, `Local`, `LocalFloor`, `BoundedFloor`),
//!     visibility state, render state (`depth_near`, `depth_far`, IPD, floor
//!     height, bounded play-area polygon), and per-frame [`XrFrame`] /
//!     [`XrViewerPose`] / [`XrView`] synthesis.
//! - **6-DoF Rigid Transforms**:
//!   - [`XrRigidTransform`]: unit quaternion `[x, y, z, w]` + 3D translation
//!     `[x, y, z]` with composition (`compose`), exact inverse (`inverse`),
//!     shortest-arc SLERP (`slerp`), point/vector transforms, and 4×4
//!     column-major world & view matrices (`to_matrix`, `to_view_matrix`).
//! - **Asymmetric Stereo Eye Frustums**:
//!   - [`XrFov`]: asymmetric tangent-based half-angle frustum (`left`, `right`,
//!     `up`, `down`) with IPD stereo separation and configurable NDC depth
//!     mapping ([`ProjectionZMode`]: OpenGL `[-1, 1]`, WebGPU `[0, 1]`,
//!     finite Reverse-Z `[1, 0]`, and infinite Reverse-Z `[1, 0)`).
//! - **Fixed-Foveated Rendering (FFR)**:
//!   - [`FoveationGrid`]: tile-level shading density map ([`FoveationTier`]:
//!     `Full`, `Half`, `Quarter`) supporting both centered fixed foveation and
//!     gaze-tracked recentering with shading-cost estimation.
//! - **Hand & Controller Input**:
//!   - 25-joint WebXR Hand Input Module [`XrHandPose`] / [`XrHandJoint`]
//!     (including pinch distance/detection and space transformation) and
//!     [`XrInputSource`] / [`XrInputTracker`] with select/squeeze edge events.

use alloc::collections::BTreeMap;
use alloc::vec;
use alloc::vec::Vec;
use core::f32::consts::FRAC_PI_4;

/// Default human inter-pupillary distance in meters (63 mm).
pub const DEFAULT_IPD_METERS: f32 = 0.063;
/// Default standing eye height above the floor in meters (`LocalFloor`).
pub const DEFAULT_FLOOR_HEIGHT_METERS: f32 = 1.6;
/// Default near clip plane in meters.
pub const DEFAULT_DEPTH_NEAR: f32 = 0.1;
/// Default far clip plane in meters.
pub const DEFAULT_DEPTH_FAR: f32 = 1000.0;
/// Number of joints defined by the WebXR Hand Input Module Level 1 specification.
pub const XR_HAND_JOINT_COUNT: usize = 25;

// ============================================================================
// 1. Minimal no_std Quaternion & 4x4 Column-Major Matrix Math
// ============================================================================

#[inline]
fn clamp01(x: f32) -> f32 {
    if x < 0.0 || x.is_nan() {
        0.0
    } else if x > 1.0 {
        1.0
    } else {
        x
    }
}

/// Normalizes a quaternion `[x, y, z, w]` to unit length; returns identity
/// `[0, 0, 0, 1]` for degenerate/zero inputs.
#[inline]
pub fn quat_normalize(q: [f32; 4]) -> [f32; 4] {
    let n2 = q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3];
    if n2 <= 1e-12 || !n2.is_finite() {
        return [0.0, 0.0, 0.0, 1.0];
    }
    let inv = 1.0 / libm::sqrtf(n2);
    [q[0] * inv, q[1] * inv, q[2] * inv, q[3] * inv]
}

/// Hamilton product `a * b` of two quaternions `[x, y, z, w]`.
#[inline]
pub fn quat_mul(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    [
        a[3] * b[0] + a[0] * b[3] + a[1] * b[2] - a[2] * b[1],
        a[3] * b[1] - a[0] * b[2] + a[1] * b[3] + a[2] * b[0],
        a[3] * b[2] + a[0] * b[1] - a[1] * b[0] + a[2] * b[3],
        a[3] * b[3] - a[0] * b[0] - a[1] * b[1] - a[2] * b[2],
    ]
}

/// Conjugate (exact inverse for a unit quaternion) `[-x, -y, -z, w]`.
#[inline]
pub fn quat_conjugate(q: [f32; 4]) -> [f32; 4] {
    [-q[0], -q[1], -q[2], q[3]]
}

/// Rotates 3D vector `v` by unit quaternion `q` (`q * (v, 0) * q^-1`).
#[inline]
pub fn quat_rotate_vec3(q: [f32; 4], v: [f32; 3]) -> [f32; 3] {
    let u = [q[0], q[1], q[2]];
    let w = q[3];
    // t = 2 * cross(u, v)
    let tx = 2.0 * (u[1] * v[2] - u[2] * v[1]);
    let ty = 2.0 * (u[2] * v[0] - u[0] * v[2]);
    let tz = 2.0 * (u[0] * v[1] - u[1] * v[0]);
    // v' = v + w * t + cross(u, t)
    [
        v[0] + w * tx + (u[1] * tz - u[2] * ty),
        v[1] + w * ty + (u[2] * tx - u[0] * tz),
        v[2] + w * tz + (u[0] * ty - u[1] * tx),
    ]
}

/// Constructs a unit quaternion from an axis (normalized internally) and angle
/// in radians.
#[inline]
pub fn quat_from_axis_angle(axis: [f32; 3], angle_rad: f32) -> [f32; 4] {
    let len = libm::sqrtf(axis[0] * axis[0] + axis[1] * axis[1] + axis[2] * axis[2]);
    if len <= 1e-8 || !len.is_finite() {
        return [0.0, 0.0, 0.0, 1.0];
    }
    let half = angle_rad * 0.5;
    let s = libm::sinf(half) / len;
    let c = libm::cosf(half);
    quat_normalize([axis[0] * s, axis[1] * s, axis[2] * s, c])
}

/// Shortest-arc spherical linear interpolation between unit quaternions `a` and `b`.
pub fn quat_slerp(a: [f32; 4], b: [f32; 4], t: f32) -> [f32; 4] {
    let t = clamp01(t);
    let mut dot = a[0] * b[0] + a[1] * b[1] + a[2] * b[2] + a[3] * b[3];
    let mut b_adj = b;
    if dot < 0.0 {
        dot = -dot;
        b_adj = [-b[0], -b[1], -b[2], -b[3]];
    }
    if dot > 0.9995 {
        let out = [
            a[0] + (b_adj[0] - a[0]) * t,
            a[1] + (b_adj[1] - a[1]) * t,
            a[2] + (b_adj[2] - a[2]) * t,
            a[3] + (b_adj[3] - a[3]) * t,
        ];
        return quat_normalize(out);
    }
    let dot_clamped = dot.clamp(-1.0, 1.0);
    let theta_0 = libm::acosf(dot_clamped);
    let sin_theta_0 = libm::sinf(theta_0);
    let theta = theta_0 * t;
    let s0 = libm::sinf(theta_0 - theta) / sin_theta_0;
    let s1 = libm::sinf(theta) / sin_theta_0;
    quat_normalize([
        a[0] * s0 + b_adj[0] * s1,
        a[1] * s0 + b_adj[1] * s1,
        a[2] * s0 + b_adj[2] * s1,
        a[3] * s0 + b_adj[3] * s1,
    ])
}

/// Multiplies two 4×4 column-major matrices (`a * b`).
#[inline]
pub fn xr_mat4_mul(a: &[f32; 16], b: &[f32; 16]) -> [f32; 16] {
    let mut out = [0.0f32; 16];
    for col in 0..4 {
        for row in 0..4 {
            out[col * 4 + row] = a[row] * b[col * 4]
                + a[4 + row] * b[col * 4 + 1]
                + a[8 + row] * b[col * 4 + 2]
                + a[12 + row] * b[col * 4 + 3];
        }
    }
    out
}

/// Multiplies a 4×4 column-major matrix by a 4D column vector (`m * v`).
#[inline]
pub fn xr_mat4_mul_vec4(m: &[f32; 16], v: [f32; 4]) -> [f32; 4] {
    [
        m[0] * v[0] + m[4] * v[1] + m[8] * v[2] + m[12] * v[3],
        m[1] * v[0] + m[5] * v[1] + m[9] * v[2] + m[13] * v[3],
        m[2] * v[0] + m[6] * v[1] + m[10] * v[2] + m[14] * v[3],
        m[3] * v[0] + m[7] * v[1] + m[11] * v[2] + m[15] * v[3],
    ]
}

// ============================================================================
// 2. 6-DoF XrRigidTransform
// ============================================================================

/// 6-DoF rigid body transform (`XRRigidTransform` in WebXR).
///
/// Represents a rotation by unit quaternion `orientation = [x, y, z, w]`
/// followed by a translation by `position = [x, y, z]`:
/// `T(p) = R(orientation) * p + position`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct XrRigidTransform {
    /// Translation in meters `[x, y, z]`.
    pub position: [f32; 3],
    /// Unit quaternion `[x, y, z, w]` (identity is `[0, 0, 0, 1]`).
    pub orientation: [f32; 4],
}

impl Default for XrRigidTransform {
    fn default() -> Self {
        Self::identity()
    }
}

impl XrRigidTransform {
    /// Identity 6-DoF transform (zero translation, identity orientation).
    #[inline]
    pub const fn identity() -> Self {
        Self {
            position: [0.0, 0.0, 0.0],
            orientation: [0.0, 0.0, 0.0, 1.0],
        }
    }

    /// Creates a new rigid transform, normalizing `orientation` to unit length.
    #[inline]
    pub fn new(position: [f32; 3], orientation: [f32; 4]) -> Self {
        Self {
            position,
            orientation: quat_normalize(orientation),
        }
    }

    /// Pure translation transform with identity rotation.
    #[inline]
    pub const fn from_translation(position: [f32; 3]) -> Self {
        Self {
            position,
            orientation: [0.0, 0.0, 0.0, 1.0],
        }
    }

    /// Pure rotation around an arbitrary axis (radians).
    #[inline]
    pub fn from_axis_angle(axis: [f32; 3], angle_rad: f32) -> Self {
        Self {
            position: [0.0, 0.0, 0.0],
            orientation: quat_from_axis_angle(axis, angle_rad),
        }
    }

    /// Rotation around +X (pitch) in radians.
    #[inline]
    pub fn from_rotation_x(angle_rad: f32) -> Self {
        Self::from_axis_angle([1.0, 0.0, 0.0], angle_rad)
    }

    /// Rotation around +Y (yaw) in radians.
    #[inline]
    pub fn from_rotation_y(angle_rad: f32) -> Self {
        Self::from_axis_angle([0.0, 1.0, 0.0], angle_rad)
    }

    /// Rotation around +Z (roll) in radians.
    #[inline]
    pub fn from_rotation_z(angle_rad: f32) -> Self {
        Self::from_axis_angle([0.0, 0.0, 1.0], angle_rad)
    }

    /// Composes `self` followed by `rhs` in matrix order (`self * rhs`), so that:
    /// `self.compose(rhs).transform_point(p) == self.transform_point(rhs.transform_point(p))`.
    #[inline]
    pub fn compose(&self, rhs: &Self) -> Self {
        let rotated_t = quat_rotate_vec3(self.orientation, rhs.position);
        Self {
            position: [
                self.position[0] + rotated_t[0],
                self.position[1] + rotated_t[1],
                self.position[2] + rotated_t[2],
            ],
            orientation: quat_normalize(quat_mul(self.orientation, rhs.orientation)),
        }
    }

    /// Exact rigid-body inverse (`T^-1`), satisfying:
    /// `self.compose(&self.inverse()) == identity` and
    /// `self.inverse().compose(self) == identity`.
    #[inline]
    pub fn inverse(&self) -> Self {
        let inv_q = quat_conjugate(quat_normalize(self.orientation));
        let inv_t = quat_rotate_vec3(inv_q, [-self.position[0], -self.position[1], -self.position[2]]);
        Self {
            position: inv_t,
            orientation: inv_q,
        }
    }

    /// Applies the rigid transform to a 3D point `p`.
    #[inline]
    pub fn transform_point(&self, p: [f32; 3]) -> [f32; 3] {
        let r = quat_rotate_vec3(self.orientation, p);
        [
            r[0] + self.position[0],
            r[1] + self.position[1],
            r[2] + self.position[2],
        ]
    }

    /// Applies only the rotational part of the transform to direction vector `v`.
    #[inline]
    pub fn rotate_vector(&self, v: [f32; 3]) -> [f32; 3] {
        quat_rotate_vec3(self.orientation, v)
    }

    /// Linearly interpolates translation and SLERPs orientation between `self` and `other`.
    #[inline]
    pub fn slerp(&self, other: &Self, t: f32) -> Self {
        let t = clamp01(t);
        Self {
            position: [
                self.position[0] + (other.position[0] - self.position[0]) * t,
                self.position[1] + (other.position[1] - self.position[1]) * t,
                self.position[2] + (other.position[2] - self.position[2]) * t,
            ],
            orientation: quat_slerp(self.orientation, other.orientation, t),
        }
    }

    /// Converts this rigid transform into a 4×4 column-major affine matrix `M`
    /// (`XRRigidTransform.matrix` in WebXR).
    pub fn to_matrix(&self) -> [f32; 16] {
        let [x, y, z, w] = quat_normalize(self.orientation);
        let xx = x * x;
        let yy = y * y;
        let zz = z * z;
        let xy = x * y;
        let xz = x * z;
        let yz = y * z;
        let wx = w * x;
        let wy = w * y;
        let wz = w * z;

        // Column-major layout: m[col * 4 + row]
        [
            1.0 - 2.0 * (yy + zz),
            2.0 * (xy + wz),
            2.0 * (xz - wy),
            0.0,
            2.0 * (xy - wz),
            1.0 - 2.0 * (xx + zz),
            2.0 * (yz + wx),
            0.0,
            2.0 * (xz + wy),
            2.0 * (yz - wx),
            1.0 - 2.0 * (xx + yy),
            0.0,
            self.position[0],
            self.position[1],
            self.position[2],
            1.0,
        ]
    }

    /// Returns the 4×4 column-major camera **view matrix** (`M^-1`), transforming
    /// world/reference-space coordinates into this camera/eye's local space.
    #[inline]
    pub fn to_view_matrix(&self) -> [f32; 16] {
        self.inverse().to_matrix()
    }
}

// ============================================================================
// 3. Asymmetric Stereo Eye Frustum Projection
// ============================================================================

/// Clip-space Z convention for projection matrices.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ProjectionZMode {
    /// Standard OpenGL / WebGL NDC: `z in [-1, 1]` (`near -> -1`, `far -> +1`).
    #[default]
    StandardOpenGl,
    /// Standard WebGPU / Vulkan NDC: `z in [0, 1]` (`near -> 0`, `far -> 1`).
    StandardZeroToOne,
    /// Finite Reverse-Z NDC: `z in [0, 1]` (`near -> 1`, `far -> 0`).
    ReverseZ,
    /// Infinite far-plane Reverse-Z NDC: `z in [0, 1]` (`near -> 1`, `inf -> 0`).
    ReverseZInfinite,
}

/// Asymmetric field-of-view defined by positive outward half-angle tangents
/// from the optical axis.
///
/// At `z = -near`, the frustum bounds are:
/// - `left_x   = -tan_left * near`
/// - `right_x  = +tan_right * near`
/// - `bottom_y = -tan_down * near`
/// - `top_y    = +tan_up * near`
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct XrFov {
    /// Positive tangent of the left half-angle (`tan(angle_left)`).
    pub tan_left: f32,
    /// Positive tangent of the right half-angle (`tan(angle_right)`).
    pub tan_right: f32,
    /// Positive tangent of the upward half-angle (`tan(angle_up)`).
    pub tan_up: f32,
    /// Positive tangent of the downward half-angle (`tan(angle_down)`).
    pub tan_down: f32,
}

impl XrFov {
    /// Creates an asymmetric FOV directly from positive outward tangents.
    #[inline]
    pub const fn from_tangents(
        tan_left: f32,
        tan_right: f32,
        tan_up: f32,
        tan_down: f32,
    ) -> Self {
        Self {
            tan_left,
            tan_right,
            tan_up,
            tan_down,
        }
    }

    /// Creates an asymmetric FOV from positive half-angles in radians.
    #[inline]
    pub fn from_angles(
        left_rad: f32,
        right_rad: f32,
        up_rad: f32,
        down_rad: f32,
    ) -> Self {
        Self {
            tan_left: libm::tanf(left_rad),
            tan_right: libm::tanf(right_rad),
            tan_up: libm::tanf(up_rad),
            tan_down: libm::tanf(down_rad),
        }
    }

    /// Creates a symmetric FOV from vertical field-of-view (radians) and aspect
    /// ratio (`width / height`).
    #[inline]
    pub fn symmetric(vertical_fov_rad: f32, aspect: f32) -> Self {
        let tan_v = libm::tanf(vertical_fov_rad * 0.5);
        let tan_h = tan_v * aspect.max(1e-4);
        Self {
            tan_left: tan_h,
            tan_right: tan_h,
            tan_up: tan_v,
            tan_down: tan_v,
        }
    }

    /// Returns the horizontally mirrored FOV (swapping `tan_left` and `tan_right`),
    /// matching the left/right nasal-temporal canted symmetry of stereo HMDs.
    #[inline]
    pub const fn mirrored_horizontal(&self) -> Self {
        Self {
            tan_left: self.tan_right,
            tan_right: self.tan_left,
            tan_up: self.tan_up,
            tan_down: self.tan_down,
        }
    }

    /// Typical asymmetric HMD left-eye FOV (~50° temporal/left, ~42° nasal/right,
    /// ~45° up, ~45° down).
    pub fn default_left_eye() -> Self {
        Self::from_angles(
            50.0_f32.to_radians(),
            42.0_f32.to_radians(),
            FRAC_PI_4,
            FRAC_PI_4,
        )
    }

    /// Typical asymmetric HMD right-eye FOV (horizontally mirrored left eye).
    pub fn default_right_eye() -> Self {
        Self::default_left_eye().mirrored_horizontal()
    }

    /// Builds a right-handed 4×4 column-major perspective projection matrix
    /// (camera looks down `-Z`) for the requested [`ProjectionZMode`].
    pub fn projection_matrix(&self, near: f32, far: f32, z_mode: ProjectionZMode) -> [f32; 16] {
        let near = near.max(1e-5);
        let far = far.max(near + 1e-4);

        let l = -self.tan_left;
        let r = self.tan_right;
        let b = -self.tan_down;
        let t = self.tan_up;

        let inv_w = 1.0 / (r - l).max(1e-6);
        let inv_h = 1.0 / (t - b).max(1e-6);

        let m00 = 2.0 * inv_w;
        let m11 = 2.0 * inv_h;
        let m20 = (r + l) * inv_w;
        let m21 = (t + b) * inv_h;

        let (m22, m32) = match z_mode {
            ProjectionZMode::StandardOpenGl => {
                // z_ndc = (m22 * z_eye + m32) / (-z_eye)
                // z_eye = -near -> -1, z_eye = -far -> +1
                let inv_nf = 1.0 / (near - far);
                ((far + near) * inv_nf, (2.0 * far * near) * inv_nf)
            }
            ProjectionZMode::StandardZeroToOne => {
                // z_eye = -near -> 0, z_eye = -far -> 1
                let inv_nf = 1.0 / (near - far);
                (far * inv_nf, (far * near) * inv_nf)
            }
            ProjectionZMode::ReverseZ => {
                // z_eye = -near -> 1, z_eye = -far -> 0
                let inv_fn = 1.0 / (far - near);
                (near * inv_fn, (far * near) * inv_fn)
            }
            ProjectionZMode::ReverseZInfinite => {
                // z_eye = -near -> 1, z_eye = -inf -> 0
                (0.0, near)
            }
        };

        // Column-major: [col0, col1, col2, col3]
        [
            m00, 0.0, 0.0, 0.0,
            0.0, m11, 0.0, 0.0,
            m20, m21, m22, -1.0,
            0.0, 0.0, m32, 0.0,
        ]
    }
}

// ============================================================================
// 4. WebXR Session, Reference Spaces, Stereo Views & Frames
// ============================================================================

/// WebXR session mode (`XRSessionMode`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum XrSessionMode {
    Inline,
    ImmersiveVr,
    ImmersiveAr,
}

impl XrSessionMode {
    /// Returns `true` for stereo immersive modes (`ImmersiveVr`, `ImmersiveAr`).
    #[inline]
    pub const fn is_immersive(self) -> bool {
        matches!(self, Self::ImmersiveVr | Self::ImmersiveAr)
    }
}

/// WebXR reference space type (`XRReferenceSpaceType`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum XrReferenceSpace {
    /// Head-locked space centered at the viewer's current pose.
    Viewer,
    /// Seated/stationary origin at initial viewer head position.
    Local,
    /// Standing space whose `y = 0` plane sits at the physical floor.
    LocalFloor,
    /// Standing room-scale space with a floor plane and convex play-area bounds.
    BoundedFloor,
}

/// WebXR session visibility state (`XRVisibilityState`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum XrVisibilityState {
    #[default]
    Visible,
    VisibleBlurred,
    Hidden,
}

/// Eye identifier for an [`XrView`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum XrEye {
    None,
    Left,
    Right,
}

/// Pixel viewport rectangle within the XR framebuffer (`XRViewport`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct XrViewport {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// Per-eye view pose, view matrix, projection matrix, and viewport (`XRView`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct XrView {
    pub eye: XrEye,
    /// Eye pose in the requested [`XrReferenceSpace`].
    pub transform: XrRigidTransform,
    /// 4×4 column-major view matrix (`transform.to_view_matrix()`).
    pub view_matrix: [f32; 16],
    /// 4×4 column-major projection matrix for this eye.
    pub projection_matrix: [f32; 16],
    /// Field-of-view tangents used to construct `projection_matrix`.
    pub fov: XrFov,
    /// Viewport rectangle in the swapchain/framebuffer.
    pub viewport: XrViewport,
}

/// Viewer pose and views for a single frame in a chosen [`XrReferenceSpace`].
#[derive(Clone, Debug, PartialEq)]
pub struct XrViewerPose {
    pub reference_space: XrReferenceSpace,
    /// Head/viewer pose expressed in `reference_space`.
    pub transform: XrRigidTransform,
    /// 1 view for `Inline`, 2 stereo views (`Left`, `Right`) for immersive modes.
    pub views: Vec<XrView>,
    pub emulated_position: bool,
}

/// A single WebXR animation frame (`XRFrame`).
#[derive(Clone, Debug, PartialEq)]
pub struct XrFrame {
    pub frame_index: u64,
    pub predicted_display_time_ms: f64,
    pub viewer_pose: XrViewerPose,
}

/// Render and optical configuration for an [`XrSession`].
#[derive(Clone, Debug, PartialEq)]
pub struct XrRenderState {
    pub depth_near: f32,
    pub depth_far: f32,
    pub inline_vertical_fov_rad: f32,
    pub projection_z_mode: ProjectionZMode,
    /// Inter-pupillary distance in meters (e.g., `0.063`).
    pub ipd: f32,
    /// Physical eye height above the floor in meters for `LocalFloor` / `BoundedFloor`.
    pub floor_height: f32,
    /// Asymmetric FOV for left eye in immersive modes.
    pub left_fov: XrFov,
    /// Asymmetric FOV for right eye in immersive modes.
    pub right_fov: XrFov,
    /// Target framebuffer width in pixels (combined side-by-side width in stereo).
    pub framebuffer_width: u32,
    /// Target framebuffer height in pixels.
    pub framebuffer_height: u32,
    /// Optional 2D `(x, z)` play-area boundary polygon in meters for `BoundedFloor`.
    pub bounds_geometry: Vec<[f32; 2]>,
}

impl Default for XrRenderState {
    fn default() -> Self {
        Self {
            depth_near: DEFAULT_DEPTH_NEAR,
            depth_far: DEFAULT_DEPTH_FAR,
            inline_vertical_fov_rad: core::f32::consts::FRAC_PI_2,
            projection_z_mode: ProjectionZMode::StandardOpenGl,
            ipd: DEFAULT_IPD_METERS,
            floor_height: DEFAULT_FLOOR_HEIGHT_METERS,
            left_fov: XrFov::default_left_eye(),
            right_fov: XrFov::default_right_eye(),
            framebuffer_width: 2048,
            framebuffer_height: 1024,
            bounds_geometry: vec![
                [-1.5, -1.5],
                [1.5, -1.5],
                [1.5, 1.5],
                [-1.5, 1.5],
            ],
        }
    }
}

/// Pure-Rust WebXR session state machine (`XRSession`).
#[derive(Clone, Debug)]
pub struct XrSession {
    pub mode: XrSessionMode,
    pub visibility: XrVisibilityState,
    pub render_state: XrRenderState,
    /// Head pose in `Local` space (origin at initial head position).
    head_pose_local: XrRigidTransform,
    /// Optional user-defined reference space origin offset (e.g., teleport/recenter).
    reference_offset: XrRigidTransform,
    /// Input sources (controllers & tracked hands).
    pub input: XrInputTracker,
    frame_counter: u64,
    ended: bool,
}

impl XrSession {
    /// Starts a new active WebXR session in the given [`XrSessionMode`].
    pub fn new(mode: XrSessionMode) -> Self {
        Self {
            mode,
            visibility: XrVisibilityState::Visible,
            render_state: XrRenderState::default(),
            head_pose_local: XrRigidTransform::identity(),
            reference_offset: XrRigidTransform::identity(),
            input: XrInputTracker::new(),
            frame_counter: 0,
            ended: false,
        }
    }

    /// Returns `true` if `end()` has been called on this session.
    #[inline]
    pub const fn is_ended(&self) -> bool {
        self.ended
    }

    /// Ends the session; subsequent `next_frame()` calls return `None`.
    pub fn end(&mut self) {
        self.ended = true;
        self.visibility = XrVisibilityState::Hidden;
    }

    /// Updates the session's visibility state.
    pub fn set_visibility(&mut self, visibility: XrVisibilityState) {
        self.visibility = visibility;
    }

    /// Updates the current head/viewer pose in `Local` space.
    pub fn set_head_pose(&mut self, pose_local: XrRigidTransform) {
        self.head_pose_local = pose_local;
    }

    /// Returns the current head/viewer pose in `Local` space.
    #[inline]
    pub const fn head_pose_local(&self) -> XrRigidTransform {
        self.head_pose_local
    }

    /// Sets an additional reference-space origin offset (`getOffsetReferenceSpace`).
    pub fn set_reference_offset(&mut self, offset: XrRigidTransform) {
        self.reference_offset = offset;
    }

    /// Sets the inter-pupillary distance (clamped to `[0.04, 0.09]` meters).
    pub fn set_ipd(&mut self, ipd_meters: f32) {
        self.render_state.ipd = ipd_meters.clamp(0.04, 0.09);
    }

    /// Sets the physical floor-to-eye height in meters (`>= 0.0`).
    pub fn set_floor_height(&mut self, floor_height_meters: f32) {
        self.render_state.floor_height = floor_height_meters.max(0.0);
    }

    /// Sets the projection depth range mode (`StandardOpenGl`, `StandardZeroToOne`,
    /// `ReverseZ`, or `ReverseZInfinite`).
    pub fn set_projection_z_mode(&mut self, mode: ProjectionZMode) {
        self.render_state.projection_z_mode = mode;
    }

    /// Transforms a `Local`-space pose into the requested [`XrReferenceSpace`].
    ///
    /// - `Viewer`: expresses `pose_local` relative to the current head pose
    ///   (`head_local^-1 * pose_local`), so the viewer itself is at identity.
    /// - `Local`: applies `reference_offset^-1 * pose_local`.
    /// - `LocalFloor` / `BoundedFloor`: shifts `Y` upward by `floor_height`
    ///   so the physical floor sits at `y = 0`, then applies `reference_offset^-1`.
    pub fn transform_to_reference_space(
        &self,
        pose_local: XrRigidTransform,
        space: XrReferenceSpace,
    ) -> XrRigidTransform {
        let base = match space {
            XrReferenceSpace::Viewer => self.head_pose_local.inverse().compose(&pose_local),
            XrReferenceSpace::Local => pose_local,
            XrReferenceSpace::LocalFloor | XrReferenceSpace::BoundedFloor => {
                let floor_shift =
                    XrRigidTransform::from_translation([0.0, self.render_state.floor_height, 0.0]);
                floor_shift.compose(&pose_local)
            }
        };
        self.reference_offset.inverse().compose(&base)
    }

    /// Returns `true` if the 2D floor point `(x, z)` lies inside the configured
    /// `BoundedFloor` polygon using the ray-casting point-in-polygon test.
    pub fn is_inside_bounds(&self, x: f32, z: f32) -> bool {
        let poly = &self.render_state.bounds_geometry;
        if poly.len() < 3 {
            return false;
        }
        let mut inside = false;
        let mut j = poly.len() - 1;
        for i in 0..poly.len() {
            let (xi, zi) = (poly[i][0], poly[i][1]);
            let (xj, zj) = (poly[j][0], poly[j][1]);
            let intersects = ((zi > z) != (zj > z))
                && (x < (xj - xi) * (z - zi) / (zj - zi) + xi);
            if intersects {
                inside = !inside;
            }
            j = i;
        }
        inside
    }

    /// Computes the [`XrViewerPose`] (including per-eye stereo transforms, view
    /// matrices, and projection matrices) in the specified [`XrReferenceSpace`].
    pub fn get_viewer_pose(&self, space: XrReferenceSpace) -> Option<XrViewerPose> {
        if self.ended || self.visibility == XrVisibilityState::Hidden {
            return None;
        }

        let viewer_transform = self.transform_to_reference_space(self.head_pose_local, space);
        let rs = &self.render_state;
        let fb_w = rs.framebuffer_width.max(2);
        let fb_h = rs.framebuffer_height.max(1);

        let views = if self.mode.is_immersive() {
            let half_ipd = rs.ipd * 0.5;
            let half_w = fb_w / 2;

            let left_offset = XrRigidTransform::from_translation([-half_ipd, 0.0, 0.0]);
            let right_offset = XrRigidTransform::from_translation([half_ipd, 0.0, 0.0]);

            let left_transform = viewer_transform.compose(&left_offset);
            let right_transform = viewer_transform.compose(&right_offset);

            vec![
                XrView {
                    eye: XrEye::Left,
                    transform: left_transform,
                    view_matrix: left_transform.to_view_matrix(),
                    projection_matrix: rs.left_fov.projection_matrix(
                        rs.depth_near,
                        rs.depth_far,
                        rs.projection_z_mode,
                    ),
                    fov: rs.left_fov,
                    viewport: XrViewport {
                        x: 0,
                        y: 0,
                        width: half_w,
                        height: fb_h,
                    },
                },
                XrView {
                    eye: XrEye::Right,
                    transform: right_transform,
                    view_matrix: right_transform.to_view_matrix(),
                    projection_matrix: rs.right_fov.projection_matrix(
                        rs.depth_near,
                        rs.depth_far,
                        rs.projection_z_mode,
                    ),
                    fov: rs.right_fov,
                    viewport: XrViewport {
                        x: half_w,
                        y: 0,
                        width: fb_w - half_w,
                        height: fb_h,
                    },
                },
            ]
        } else {
            let aspect = fb_w as f32 / fb_h as f32;
            let fov = XrFov::symmetric(rs.inline_vertical_fov_rad, aspect);
            vec![XrView {
                eye: XrEye::None,
                transform: viewer_transform,
                view_matrix: viewer_transform.to_view_matrix(),
                projection_matrix: fov.projection_matrix(
                    rs.depth_near,
                    rs.depth_far,
                    rs.projection_z_mode,
                ),
                fov,
                viewport: XrViewport {
                    x: 0,
                    y: 0,
                    width: fb_w,
                    height: fb_h,
                },
            }]
        };

        Some(XrViewerPose {
            reference_space: space,
            transform: viewer_transform,
            views,
            emulated_position: matches!(space, XrReferenceSpace::Viewer),
        })
    }

    /// Advances the session by one frame and synthesizes an [`XrFrame`].
    pub fn next_frame(
        &mut self,
        predicted_display_time_ms: f64,
        space: XrReferenceSpace,
    ) -> Option<XrFrame> {
        let viewer_pose = self.get_viewer_pose(space)?;
        self.frame_counter += 1;
        Some(XrFrame {
            frame_index: self.frame_counter,
            predicted_display_time_ms,
            viewer_pose,
        })
    }
}

// ============================================================================
// 5. Fixed-Foveated Rendering (FFR) Tile Density Map
// ============================================================================

/// Shading-rate density tier for a foveated rendering tile.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum FoveationTier {
    /// Full native resolution (1×1 pixel per shaded sample).
    Full,
    /// Half linear resolution (2×2 pixel block per shaded sample, 1/4 cost).
    Half,
    /// Quarter linear resolution (4×4 pixel block per shaded sample, 1/16 cost).
    Quarter,
}

impl FoveationTier {
    /// Linear resolution scale (`1.0`, `0.5`, `0.25`).
    #[inline]
    pub const fn linear_scale(self) -> f32 {
        match self {
            Self::Full => 1.0,
            Self::Half => 0.5,
            Self::Quarter => 0.25,
        }
    }

    /// Shading rate divisor along each axis (`1`, `2`, `4`).
    #[inline]
    pub const fn divisor(self) -> u32 {
        match self {
            Self::Full => 1,
            Self::Half => 2,
            Self::Quarter => 4,
        }
    }

    /// Relative fragment shading cost per tile (`1.0`, `0.25`, `0.0625`).
    #[inline]
    pub const fn fragment_cost(self) -> f32 {
        match self {
            Self::Full => 1.0,
            Self::Half => 0.25,
            Self::Quarter => 0.0625,
        }
    }
}

/// Configuration for generating a [`FoveationGrid`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FoveationConfig {
    /// WebXR `fixedFoveation` intensity in `[0.0, 1.0]`.
    /// `0.0` disables foveation (all tiles `Full`); `1.0` uses the configured
    /// `inner_radius` and `mid_radius`.
    pub foveation_level: f32,
    /// Normalized radial boundary (`[0, 1]`) for the full-resolution center
    /// fovea when `foveation_level == 1.0` (measured from `gaze_center`).
    pub inner_radius: f32,
    /// Normalized radial boundary (`[0, 1]`) for the half-resolution mid-ring
    /// when `foveation_level == 1.0`; beyond this is `Quarter`.
    pub mid_radius: f32,
    /// Normalized foveation center `[u, v]` in `[0, 1] × [0, 1]` (default `[0.5, 0.5]`).
    pub gaze_center: [f32; 2],
}

impl Default for FoveationConfig {
    fn default() -> Self {
        Self {
            foveation_level: 1.0,
            inner_radius: 0.25,
            mid_radius: 0.42,
            gaze_center: [0.5, 0.5],
        }
    }
}

/// 2D tile density map for Fixed-Foveated Rendering (FFR) or eye-tracked VRS.
#[derive(Clone, Debug, PartialEq)]
pub struct FoveationGrid {
    pub width: u32,
    pub height: u32,
    pub tile_size: u32,
    pub tiles_x: u32,
    pub tiles_y: u32,
    pub config: FoveationConfig,
    tiles: Vec<FoveationTier>,
}

impl FoveationGrid {
    /// Generates a foveation tile grid covering `width × height` pixels using
    /// `tile_size × tile_size` tiles (e.g., 16×16 or 32×32).
    pub fn generate(width: u32, height: u32, tile_size: u32, config: FoveationConfig) -> Self {
        let width = width.max(1);
        let height = height.max(1);
        let tile_size = tile_size.max(1);
        let tiles_x = width.div_ceil(tile_size);
        let tiles_y = height.div_ceil(tile_size);
        let mut grid = Self {
            width,
            height,
            tile_size,
            tiles_x,
            tiles_y,
            config,
            tiles: vec![FoveationTier::Full; (tiles_x * tiles_y) as usize],
        };
        grid.rebuild();
        grid
    }

    /// Recomputes tile tiers after changing `config` or `gaze_center`.
    pub fn rebuild(&mut self) {
        let level = clamp01(self.config.foveation_level);
        if level <= 1e-4 {
            for t in &mut self.tiles {
                *t = FoveationTier::Full;
            }
            return;
        }

        // Interpolate radii from full-screen (level = 0) down to configured radii (level = 1).
        let max_r = 1.0_f32;
        let raw_inner = if self.config.inner_radius.is_nan() {
            0.25
        } else {
            self.config.inner_radius
        };
        let inner_r = max_r + (raw_inner.clamp(0.01, 1.0) - max_r) * level;
        let raw_mid = if self.config.mid_radius.is_nan() {
            0.42
        } else {
            self.config.mid_radius
        };
        let mid_r = max_r
            + (raw_mid.clamp(inner_r, 1.0) - max_r) * level;
        let [cx, cy] = [
            clamp01(self.config.gaze_center[0]),
            clamp01(self.config.gaze_center[1]),
        ];

        for ty in 0..self.tiles_y {
            let v = (ty as f32 + 0.5) / self.tiles_y as f32;
            let dv = v - cy;
            for tx in 0..self.tiles_x {
                let u = (tx as f32 + 0.5) / self.tiles_x as f32;
                let du = u - cx;
                let dist = libm::sqrtf(du * du + dv * dv);
                let tier = if dist <= inner_r {
                    FoveationTier::Full
                } else if dist <= mid_r {
                    FoveationTier::Half
                } else {
                    FoveationTier::Quarter
                };
                self.tiles[(ty * self.tiles_x + tx) as usize] = tier;
            }
        }
    }

    /// Recenters the foveation grid on a new normalized gaze coordinate `[u, v]`
    /// and rebuilds the tile density map.
    pub fn recenter(&mut self, gaze_uv: [f32; 2]) {
        self.config.gaze_center = [clamp01(gaze_uv[0]), clamp01(gaze_uv[1])];
        self.rebuild();
    }

    /// Returns the raw tile slice in row-major order (`ty * tiles_x + tx`).
    #[inline]
    pub fn tiles(&self) -> &[FoveationTier] {
        &self.tiles
    }

    /// Returns the [`FoveationTier`] at tile coordinates `(tx, ty)`.
    #[inline]
    pub fn tier_at_tile(&self, tx: u32, ty: u32) -> Option<FoveationTier> {
        if tx < self.tiles_x && ty < self.tiles_y {
            Some(self.tiles[(ty * self.tiles_x + tx) as usize])
        } else {
            None
        }
    }

    /// Returns the [`FoveationTier`] covering pixel `(px, py)`.
    #[inline]
    pub fn tier_at_pixel(&self, px: u32, py: u32) -> Option<FoveationTier> {
        if px < self.width && py < self.height {
            self.tier_at_tile(px / self.tile_size, py / self.tile_size)
        } else {
            None
        }
    }

    /// Counts tiles in each density tier: `(full, half, quarter)`.
    pub fn tier_counts(&self) -> (usize, usize, usize) {
        let (mut full, mut half, mut quarter) = (0, 0, 0);
        for &t in &self.tiles {
            match t {
                FoveationTier::Full => full += 1,
                FoveationTier::Half => half += 1,
                FoveationTier::Quarter => quarter += 1,
            }
        }
        (full, half, quarter)
    }

    /// Estimated fragment-shading cost relative to an unfoveated full-res pass
    /// in `(0.0, 1.0]`.
    pub fn estimated_shading_cost_ratio(&self) -> f32 {
        if self.tiles.is_empty() {
            return 1.0;
        }
        let sum: f32 = self.tiles.iter().map(|t| t.fragment_cost()).sum();
        sum / self.tiles.len() as f32
    }
}

// ============================================================================
// 6. 25-Joint Hand Pose & Controller Input Source Tracker
// ============================================================================

/// Handedness of an [`XrInputSource`] or [`XrHandPose`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum XrHandedness {
    #[default]
    None,
    Left,
    Right,
}

/// Target ray mode of an [`XrInputSource`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum XrTargetRayMode {
    Gaze,
    #[default]
    TrackedPointer,
    Screen,
}

/// All 25 skeletal hand joints defined by the WebXR Hand Input Module Level 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum XrHandJoint {
    Wrist = 0,
    ThumbMetacarpal = 1,
    ThumbPhalanxProximal = 2,
    ThumbPhalanxDistal = 3,
    ThumbTip = 4,
    IndexFingerMetacarpal = 5,
    IndexFingerPhalanxProximal = 6,
    IndexFingerPhalanxIntermediate = 7,
    IndexFingerPhalanxDistal = 8,
    IndexFingerTip = 9,
    MiddleFingerMetacarpal = 10,
    MiddleFingerPhalanxProximal = 11,
    MiddleFingerPhalanxIntermediate = 12,
    MiddleFingerPhalanxDistal = 13,
    MiddleFingerTip = 14,
    RingFingerMetacarpal = 15,
    RingFingerPhalanxProximal = 16,
    RingFingerPhalanxIntermediate = 17,
    RingFingerPhalanxDistal = 18,
    RingFingerTip = 19,
    PinkyFingerMetacarpal = 20,
    PinkyFingerPhalanxProximal = 21,
    PinkyFingerPhalanxIntermediate = 22,
    PinkyFingerPhalanxDistal = 23,
    PinkyFingerTip = 24,
}

impl XrHandJoint {
    /// All 25 joints in canonical WebXR index order.
    pub const ALL: [XrHandJoint; XR_HAND_JOINT_COUNT] = [
        Self::Wrist,
        Self::ThumbMetacarpal,
        Self::ThumbPhalanxProximal,
        Self::ThumbPhalanxDistal,
        Self::ThumbTip,
        Self::IndexFingerMetacarpal,
        Self::IndexFingerPhalanxProximal,
        Self::IndexFingerPhalanxIntermediate,
        Self::IndexFingerPhalanxDistal,
        Self::IndexFingerTip,
        Self::MiddleFingerMetacarpal,
        Self::MiddleFingerPhalanxProximal,
        Self::MiddleFingerPhalanxIntermediate,
        Self::MiddleFingerPhalanxDistal,
        Self::MiddleFingerTip,
        Self::RingFingerMetacarpal,
        Self::RingFingerPhalanxProximal,
        Self::RingFingerPhalanxIntermediate,
        Self::RingFingerPhalanxDistal,
        Self::RingFingerTip,
        Self::PinkyFingerMetacarpal,
        Self::PinkyFingerPhalanxProximal,
        Self::PinkyFingerPhalanxIntermediate,
        Self::PinkyFingerPhalanxDistal,
        Self::PinkyFingerTip,
    ];

    /// Zero-based index in `0..25`.
    #[inline]
    pub const fn index(self) -> usize {
        self as usize
    }

    /// Converts a zero-based index into an [`XrHandJoint`].
    #[inline]
    pub const fn from_index(idx: usize) -> Option<Self> {
        if idx < XR_HAND_JOINT_COUNT {
            Some(Self::ALL[idx])
        } else {
            None
        }
    }

    /// Returns the anatomical parent joint in the hand kinematic tree, or `None`
    /// for [`XrHandJoint::Wrist`].
    pub const fn parent(self) -> Option<Self> {
        match self {
            Self::Wrist => None,
            Self::ThumbMetacarpal
            | Self::IndexFingerMetacarpal
            | Self::MiddleFingerMetacarpal
            | Self::RingFingerMetacarpal
            | Self::PinkyFingerMetacarpal => Some(Self::Wrist),
            Self::ThumbPhalanxProximal => Some(Self::ThumbMetacarpal),
            Self::ThumbPhalanxDistal => Some(Self::ThumbPhalanxProximal),
            Self::ThumbTip => Some(Self::ThumbPhalanxDistal),
            Self::IndexFingerPhalanxProximal => Some(Self::IndexFingerMetacarpal),
            Self::IndexFingerPhalanxIntermediate => Some(Self::IndexFingerPhalanxProximal),
            Self::IndexFingerPhalanxDistal => Some(Self::IndexFingerPhalanxIntermediate),
            Self::IndexFingerTip => Some(Self::IndexFingerPhalanxDistal),
            Self::MiddleFingerPhalanxProximal => Some(Self::MiddleFingerMetacarpal),
            Self::MiddleFingerPhalanxIntermediate => Some(Self::MiddleFingerPhalanxProximal),
            Self::MiddleFingerPhalanxDistal => Some(Self::MiddleFingerPhalanxIntermediate),
            Self::MiddleFingerTip => Some(Self::MiddleFingerPhalanxDistal),
            Self::RingFingerPhalanxProximal => Some(Self::RingFingerMetacarpal),
            Self::RingFingerPhalanxIntermediate => Some(Self::RingFingerPhalanxProximal),
            Self::RingFingerPhalanxDistal => Some(Self::RingFingerPhalanxIntermediate),
            Self::RingFingerTip => Some(Self::RingFingerPhalanxDistal),
            Self::PinkyFingerPhalanxProximal => Some(Self::PinkyFingerMetacarpal),
            Self::PinkyFingerPhalanxIntermediate => Some(Self::PinkyFingerPhalanxProximal),
            Self::PinkyFingerPhalanxDistal => Some(Self::PinkyFingerPhalanxIntermediate),
            Self::PinkyFingerTip => Some(Self::PinkyFingerPhalanxDistal),
        }
    }
}

/// Pose and radius of a single hand joint (`XRJointPose`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct XrJointPose {
    pub transform: XrRigidTransform,
    /// Joint collision/skinning radius in meters.
    pub radius: f32,
    /// Whether this joint has valid tracking data in the current frame.
    pub tracked: bool,
}

impl Default for XrJointPose {
    fn default() -> Self {
        Self {
            transform: XrRigidTransform::identity(),
            radius: 0.008,
            tracked: false,
        }
    }
}

/// Complete 25-joint skeletal hand pose (`XRHand`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct XrHandPose {
    pub handedness: XrHandedness,
    pub joints: [XrJointPose; XR_HAND_JOINT_COUNT],
}

impl XrHandPose {
    /// Creates an empty (untracked) 25-joint hand pose for `handedness`.
    pub fn new(handedness: XrHandedness) -> Self {
        Self {
            handedness,
            joints: [XrJointPose::default(); XR_HAND_JOINT_COUNT],
        }
    }

    /// Returns a reference to a specific joint's pose.
    #[inline]
    pub const fn joint(&self, joint: XrHandJoint) -> &XrJointPose {
        &self.joints[joint.index()]
    }

    /// Updates a specific joint's pose and marks it tracked.
    #[inline]
    pub fn set_joint(&mut self, joint: XrHandJoint, transform: XrRigidTransform, radius: f32) {
        self.joints[joint.index()] = XrJointPose {
            transform,
            radius: radius.max(0.0),
            tracked: true,
        };
    }

    /// Number of currently tracked joints (`0..=25`).
    pub fn tracked_count(&self) -> usize {
        self.joints.iter().filter(|j| j.tracked).count()
    }

    /// Returns `true` when all 25 joints have valid tracking data.
    #[inline]
    pub fn is_complete(&self) -> bool {
        self.tracked_count() == XR_HAND_JOINT_COUNT
    }

    /// Euclidean distance in meters between `ThumbTip` and `IndexFingerTip`,
    /// or `None` if either tip is untracked.
    pub fn pinch_distance(&self) -> Option<f32> {
        let thumb = self.joint(XrHandJoint::ThumbTip);
        let index = self.joint(XrHandJoint::IndexFingerTip);
        if !thumb.tracked || !index.tracked {
            return None;
        }
        let dx = thumb.transform.position[0] - index.transform.position[0];
        let dy = thumb.transform.position[1] - index.transform.position[1];
        let dz = thumb.transform.position[2] - index.transform.position[2];
        Some(libm::sqrtf(dx * dx + dy * dy + dz * dz))
    }

    /// Returns `true` if thumb and index tips are tracked and within `threshold_m`.
    #[inline]
    pub fn is_pinching(&self, threshold_m: f32) -> bool {
        self.pinch_distance().is_some_and(|d| d <= threshold_m)
    }

    /// Transforms every tracked joint pose by `space_transform` (e.g., from
    /// `Local` into `LocalFloor` space).
    pub fn transformed(&self, space_transform: &XrRigidTransform) -> Self {
        let mut out = *self;
        for joint in &mut out.joints {
            if joint.tracked {
                joint.transform = space_transform.compose(&joint.transform);
            }
        }
        out
    }
}

/// Button state on an XR controller gamepad (`GamepadButton`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct XrGamepadButton {
    pub pressed: bool,
    pub touched: bool,
    /// Analog trigger/button value in `[0.0, 1.0]`.
    pub value: f32,
}

/// Controller gamepad axes and buttons (`xr-standard` mapping).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct XrGamepadState {
    /// `[touchpad_x, touchpad_y, thumbstick_x, thumbstick_y]` in `[-1.0, 1.0]`.
    pub axes: [f32; 4],
    /// `[trigger, squeeze, touchpad, thumbstick, primary_a/x, secondary_b/y, menu, thumbrest]`.
    pub buttons: [XrGamepadButton; 8],
}

/// A tracked WebXR controller or hand input source (`XRInputSource`).
#[derive(Clone, Debug, PartialEq)]
pub struct XrInputSource {
    pub id: u32,
    pub handedness: XrHandedness,
    pub target_ray_mode: XrTargetRayMode,
    /// Primary pointing ray pose in `Local` space.
    pub target_ray_pose: XrRigidTransform,
    /// Optional physical grip pose in `Local` space.
    pub grip_pose: Option<XrRigidTransform>,
    /// Optional 25-joint skeletal hand pose.
    pub hand: Option<XrHandPose>,
    /// Controller analog axes and buttons.
    pub gamepad: XrGamepadState,
    /// Current primary select (trigger/pinch) active state.
    pub select_pressed: bool,
    /// Current squeeze (grip) active state.
    pub squeeze_pressed: bool,
}

impl XrInputSource {
    /// Creates a new tracked controller input source.
    pub fn new_controller(id: u32, handedness: XrHandedness) -> Self {
        Self {
            id,
            handedness,
            target_ray_mode: XrTargetRayMode::TrackedPointer,
            target_ray_pose: XrRigidTransform::identity(),
            grip_pose: Some(XrRigidTransform::identity()),
            hand: None,
            gamepad: XrGamepadState::default(),
            select_pressed: false,
            squeeze_pressed: false,
        }
    }

    /// Creates a new tracked hand input source with a 25-joint [`XrHandPose`].
    pub fn new_hand(id: u32, handedness: XrHandedness) -> Self {
        Self {
            id,
            handedness,
            target_ray_mode: XrTargetRayMode::TrackedPointer,
            target_ray_pose: XrRigidTransform::identity(),
            grip_pose: None,
            hand: Some(XrHandPose::new(handedness)),
            gamepad: XrGamepadState::default(),
            select_pressed: false,
            squeeze_pressed: false,
        }
    }
}

/// Edge-triggered WebXR input action events (`selectstart`, `select`, `selectend`,
/// `squeezestart`, `squeeze`, `squeezeend`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum XrInputEventKind {
    SelectStart,
    Select,
    SelectEnd,
    SqueezeStart,
    Squeeze,
    SqueezeEnd,
}

/// An input event emitted by [`XrInputTracker`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct XrInputEvent {
    pub source_id: u32,
    pub handedness: XrHandedness,
    pub kind: XrInputEventKind,
}

/// Manages active [`XrInputSource`]s and emits select/squeeze edge events.
#[derive(Clone, Debug, Default)]
pub struct XrInputTracker {
    sources: BTreeMap<u32, XrInputSource>,
    pending_events: Vec<XrInputEvent>,
}

impl XrInputTracker {
    /// Creates an empty input tracker.
    pub fn new() -> Self {
        Self {
            sources: BTreeMap::new(),
            pending_events: Vec::new(),
        }
    }

    /// Registers or replaces an input source by `source.id`.
    pub fn upsert_source(&mut self, source: XrInputSource) {
        self.sources.insert(source.id, source);
    }

    /// Removes an input source by ID.
    pub fn remove_source(&mut self, id: u32) -> Option<XrInputSource> {
        self.sources.remove(&id)
    }

    /// Looks up an input source by ID.
    #[inline]
    pub fn get(&self, id: u32) -> Option<&XrInputSource> {
        self.sources.get(&id)
    }

    /// Looks up a mutable input source by ID.
    #[inline]
    pub fn get_mut(&mut self, id: u32) -> Option<&mut XrInputSource> {
        self.sources.get_mut(&id)
    }

    /// Returns the number of registered input sources.
    #[inline]
    pub fn len(&self) -> usize {
        self.sources.len()
    }

    /// Returns `true` when no input sources are connected.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.sources.is_empty()
    }

    /// Updates select/squeeze button states for `source_id`, recording
    /// WebXR-compliant edge events (`*Start`, action, `*End`).
    pub fn update_actions(&mut self, source_id: u32, select: bool, squeeze: bool) -> bool {
        let Some(src) = self.sources.get_mut(&source_id) else {
            return false;
        };
        let handedness = src.handedness;

        if select && !src.select_pressed {
            self.pending_events.push(XrInputEvent {
                source_id,
                handedness,
                kind: XrInputEventKind::SelectStart,
            });
        } else if !select && src.select_pressed {
            self.pending_events.push(XrInputEvent {
                source_id,
                handedness,
                kind: XrInputEventKind::Select,
            });
            self.pending_events.push(XrInputEvent {
                source_id,
                handedness,
                kind: XrInputEventKind::SelectEnd,
            });
        }
        src.select_pressed = select;

        if squeeze && !src.squeeze_pressed {
            self.pending_events.push(XrInputEvent {
                source_id,
                handedness,
                kind: XrInputEventKind::SqueezeStart,
            });
        } else if !squeeze && src.squeeze_pressed {
            self.pending_events.push(XrInputEvent {
                source_id,
                handedness,
                kind: XrInputEventKind::Squeeze,
            });
            self.pending_events.push(XrInputEvent {
                source_id,
                handedness,
                kind: XrInputEventKind::SqueezeEnd,
            });
        }
        src.squeeze_pressed = squeeze;
        true
    }

    /// Updates a single joint pose on a hand input source and optionally
    /// synthesizes select state from thumb-index pinch (`pinch_threshold_m`).
    pub fn update_hand_joint(
        &mut self,
        source_id: u32,
        joint: XrHandJoint,
        transform: XrRigidTransform,
        radius: f32,
        pinch_threshold_m: Option<f32>,
    ) -> bool {
        let Some(src) = self.sources.get_mut(&source_id) else {
            return false;
        };
        let Some(hand) = src.hand.as_mut() else {
            return false;
        };
        hand.set_joint(joint, transform, radius);
        if let Some(thresh) = pinch_threshold_m {
            let pinching = hand.is_pinching(thresh);
            let squeeze = src.squeeze_pressed;
            self.update_actions(source_id, pinching, squeeze);
        }
        true
    }

    /// Drains all queued input events emitted since the last drain.
    pub fn drain_events(&mut self) -> Vec<XrInputEvent> {
        core::mem::take(&mut self.pending_events)
    }
}

// ============================================================================
// 7. Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use core::f32::consts::{FRAC_PI_2, FRAC_PI_3, PI};

    fn approx_eq(a: f32, b: f32, eps: f32) -> bool {
        libm::fabsf(a - b) <= eps
    }

    fn approx_vec3(a: [f32; 3], b: [f32; 3], eps: f32) -> bool {
        approx_eq(a[0], b[0], eps) && approx_eq(a[1], b[1], eps) && approx_eq(a[2], b[2], eps)
    }

    fn approx_mat4(a: &[f32; 16], b: &[f32; 16], eps: f32) -> bool {
        a.iter().zip(b.iter()).all(|(&x, &y)| approx_eq(x, y, eps))
    }

    fn mat4_identity() -> [f32; 16] {
        [
            1.0, 0.0, 0.0, 0.0,
            0.0, 1.0, 0.0, 0.0,
            0.0, 0.0, 1.0, 0.0,
            0.0, 0.0, 0.0, 1.0,
        ]
    }

    #[test]
    fn rigid_transform_compose_and_inverse_identity() {
        let a = XrRigidTransform::new([1.25, -0.5, 3.0], quat_from_axis_angle([0.0, 1.0, 0.0], FRAC_PI_3));
        let b = XrRigidTransform::new([-0.75, 2.0, -1.5], quat_from_axis_angle([1.0, 0.3, -0.2], 0.85));

        // Composition matches sequential point transformation
        let composed = a.compose(&b);
        let p = [0.4, -1.2, 2.7];
        let p_seq = a.transform_point(b.transform_point(p));
        let p_comp = composed.transform_point(p);
        assert!(approx_vec3(p_seq, p_comp, 1e-5), "seq={p_seq:?} comp={p_comp:?}");

        // Exact inverse: T * T^-1 == I and T^-1 * T == I
        let inv = composed.inverse();
        let right_id = composed.compose(&inv);
        let left_id = inv.compose(&composed);
        assert!(approx_vec3(right_id.position, [0.0, 0.0, 0.0], 1e-5));
        assert!(approx_vec3(left_id.position, [0.0, 0.0, 0.0], 1e-5));
        assert!(approx_eq(libm::fabsf(right_id.orientation[3]), 1.0, 1e-5));
        assert!(approx_eq(libm::fabsf(left_id.orientation[3]), 1.0, 1e-5));

        // 4x4 world matrix * view matrix == identity
        let world = composed.to_matrix();
        let view = composed.to_view_matrix();
        let prod = xr_mat4_mul(&world, &view);
        assert!(approx_mat4(&prod, &mat4_identity(), 1e-5));

        // Matrix multiplication matches transform_point
        let p_mat = xr_mat4_mul_vec4(&world, [p[0], p[1], p[2], 1.0]);
        assert!(approx_vec3([p_mat[0], p_mat[1], p_mat[2]], p_comp, 1e-5));
        assert!(approx_eq(p_mat[3], 1.0, 1e-6));
    }

    #[test]
    fn rigid_transform_slerp_and_degenerate_quat() {
        // Degenerate zero quaternion normalizes safely to identity
        let safe = XrRigidTransform::new([1.0, 2.0, 3.0], [0.0, 0.0, 0.0, 0.0]);
        assert_eq!(safe.orientation, [0.0, 0.0, 0.0, 1.0]);

        let t0 = XrRigidTransform::from_translation([0.0, 0.0, 0.0]);
        let t1 = XrRigidTransform::new(
            [2.0, 4.0, -2.0],
            quat_from_axis_angle([0.0, 1.0, 0.0], FRAC_PI_2),
        );
        let mid = t0.slerp(&t1, 0.5);
        assert!(approx_vec3(mid.position, [1.0, 2.0, -1.0], 1e-5));
        let expected_q = quat_from_axis_angle([0.0, 1.0, 0.0], FRAC_PI_4);
        let dot = mid.orientation[0] * expected_q[0]
            + mid.orientation[1] * expected_q[1]
            + mid.orientation[2] * expected_q[2]
            + mid.orientation[3] * expected_q[3];
        assert!(approx_eq(libm::fabsf(dot), 1.0, 1e-5));
    }

    #[test]
    fn asymmetric_stereo_frustum_symmetry_and_ipd_offset() {
        let mut session = XrSession::new(XrSessionMode::ImmersiveVr);
        session.set_ipd(0.064);
        session.set_head_pose(XrRigidTransform::new(
            [1.0, 0.2, -2.0],
            quat_from_axis_angle([0.0, 1.0, 0.0], FRAC_PI_2), // facing -X
        ));

        let pose = session
            .get_viewer_pose(XrReferenceSpace::Local)
            .expect("active VR session yields viewer pose");
        assert_eq!(pose.views.len(), 2);
        let left = &pose.views[0];
        let right = &pose.views[1];
        assert_eq!(left.eye, XrEye::Left);
        assert_eq!(right.eye, XrEye::Right);

        // Inter-eye Euclidean distance equals configured IPD (0.064 m)
        let dx = right.transform.position[0] - left.transform.position[0];
        let dy = right.transform.position[1] - left.transform.position[1];
        let dz = right.transform.position[2] - left.transform.position[2];
        let dist = libm::sqrtf(dx * dx + dy * dy + dz * dz);
        assert!(approx_eq(dist, 0.064, 1e-5), "eye dist={dist}");

        // Head yawed +90° around Y: viewer +X maps to world -Z
        // so left eye is at +0.032 Z and right eye is at -0.032 Z relative to head.
        assert!(approx_vec3(left.transform.position, [1.0, 0.2, -2.0 + 0.032], 1e-5));
        assert!(approx_vec3(right.transform.position, [1.0, 0.2, -2.0 - 0.032], 1e-5));

        // Asymmetric projection matrices are horizontally mirrored:
        // m[0] (X scale) equal, m[5] (Y scale) equal, m[8] (X shear/asymmetry) negated!
        assert!(approx_eq(left.projection_matrix[0], right.projection_matrix[0], 1e-6));
        assert!(approx_eq(left.projection_matrix[5], right.projection_matrix[5], 1e-6));
        assert!(approx_eq(left.projection_matrix[8], -right.projection_matrix[8], 1e-6));
        assert!(libm::fabsf(left.projection_matrix[8]) > 0.05, "expected non-zero asymmetry");

        // Side-by-side stereo viewports partition the framebuffer cleanly
        assert_eq!(left.viewport.x, 0);
        assert_eq!(right.viewport.x, left.viewport.width);
        assert_eq!(
            left.viewport.width + right.viewport.width,
            session.render_state.framebuffer_width
        );
    }

    #[test]
    fn projection_z_modes_ndc_mapping() {
        let fov = XrFov::default_left_eye();
        let near = 0.1;
        let far = 100.0;

        let project_z = |mode: ProjectionZMode, z_eye: f32| -> f32 {
            let p = fov.projection_matrix(near, far, mode);
            let clip = xr_mat4_mul_vec4(&p, [0.0, 0.0, z_eye, 1.0]);
            clip[2] / clip[3]
        };

        // OpenGL: near -> -1, far -> +1
        assert!(approx_eq(project_z(ProjectionZMode::StandardOpenGl, -near), -1.0, 1e-5));
        assert!(approx_eq(project_z(ProjectionZMode::StandardOpenGl, -far), 1.0, 1e-5));

        // WebGPU 0..1: near -> 0, far -> 1
        assert!(approx_eq(project_z(ProjectionZMode::StandardZeroToOne, -near), 0.0, 1e-5));
        assert!(approx_eq(project_z(ProjectionZMode::StandardZeroToOne, -far), 1.0, 1e-5));

        // Reverse-Z finite: near -> 1, far -> 0
        assert!(approx_eq(project_z(ProjectionZMode::ReverseZ, -near), 1.0, 1e-5));
        assert!(approx_eq(project_z(ProjectionZMode::ReverseZ, -far), 0.0, 1e-5));

        // Reverse-Z infinite: near -> 1, very far -> ~0
        assert!(approx_eq(project_z(ProjectionZMode::ReverseZInfinite, -near), 1.0, 1e-5));
        assert!(project_z(ProjectionZMode::ReverseZInfinite, -10_000.0) < 1e-4);
        assert!(project_z(ProjectionZMode::ReverseZInfinite, -10_000.0) > 0.0);
    }

    #[test]
    fn reference_space_floor_height_and_bounded_floor() {
        let mut session = XrSession::new(XrSessionMode::ImmersiveAr);
        session.set_floor_height(1.72);
        session.set_head_pose(XrRigidTransform::from_translation([0.3, 0.05, -0.4]));

        let local_pose = session.get_viewer_pose(XrReferenceSpace::Local).unwrap();
        let floor_pose = session.get_viewer_pose(XrReferenceSpace::LocalFloor).unwrap();
        let viewer_pose = session.get_viewer_pose(XrReferenceSpace::Viewer).unwrap();
        let bounded_pose = session.get_viewer_pose(XrReferenceSpace::BoundedFloor).unwrap();

        // LocalFloor and BoundedFloor lift Y by floor_height (1.72 m)
        assert!(approx_vec3(local_pose.transform.position, [0.3, 0.05, -0.4], 1e-6));
        assert!(approx_vec3(floor_pose.transform.position, [0.3, 1.77, -0.4], 1e-6));
        assert!(approx_vec3(bounded_pose.transform.position, [0.3, 1.77, -0.4], 1e-6));

        // Viewer space centers the head at identity
        assert!(approx_vec3(viewer_pose.transform.position, [0.0, 0.0, 0.0], 1e-6));
        assert!(viewer_pose.emulated_position);

        // Play-area bounds check
        assert!(session.is_inside_bounds(0.0, 0.0));
        assert!(session.is_inside_bounds(1.4, -1.4));
        assert!(!session.is_inside_bounds(2.0, 0.0));

        // Inline session returns 1 mono view, and ending session stops frame delivery
        let mut inline = XrSession::new(XrSessionMode::Inline);
        let frame = inline.next_frame(16.67, XrReferenceSpace::Local).unwrap();
        assert_eq!(frame.frame_index, 1);
        assert_eq!(frame.viewer_pose.views.len(), 1);
        assert_eq!(frame.viewer_pose.views[0].eye, XrEye::None);
        inline.end();
        assert!(inline.is_ended());
        assert!(inline.next_frame(33.33, XrReferenceSpace::Local).is_none());
    }

    #[test]
    fn foveation_grid_density_tiers_and_recentering() {
        let cfg = FoveationConfig {
            foveation_level: 1.0,
            inner_radius: 0.20,
            mid_radius: 0.40,
            gaze_center: [0.5, 0.5],
        };
        let mut grid = FoveationGrid::generate(512, 512, 32, cfg);
        assert_eq!((grid.tiles_x, grid.tiles_y), (16, 16));

        // Center pixel is Full, mid-ring is Half, corner periphery is Quarter
        assert_eq!(grid.tier_at_pixel(256, 256), Some(FoveationTier::Full));
        assert_eq!(grid.tier_at_pixel(256, 100), Some(FoveationTier::Half));
        assert_eq!(grid.tier_at_pixel(0, 0), Some(FoveationTier::Quarter));
        assert_eq!(grid.tier_at_pixel(511, 511), Some(FoveationTier::Quarter));
        assert_eq!(grid.tier_at_pixel(512, 512), None);

        let (full, half, quarter) = grid.tier_counts();
        assert_eq!(full + half + quarter, 256);
        assert!(full > 0 && half > 0 && quarter > 0);
        let cost = grid.estimated_shading_cost_ratio();
        assert!(cost > 0.1 && cost < 0.6, "expected strong FFR savings, got {cost}");

        // Eye-tracked recentering shifts Full-res fovea to top-left corner
        grid.recenter([0.1, 0.1]);
        assert_eq!(grid.tier_at_pixel(32, 32), Some(FoveationTier::Full));
        assert_eq!(grid.tier_at_pixel(480, 480), Some(FoveationTier::Quarter));

        // Zero foveation level disables foveation (100% Full)
        let flat = FoveationGrid::generate(
            256,
            256,
            32,
            FoveationConfig {
                foveation_level: 0.0,
                ..cfg
            },
        );
        assert_eq!(flat.tier_counts(), (64, 0, 0));
        assert!(approx_eq(flat.estimated_shading_cost_ratio(), 1.0, 1e-6));
    }

    #[test]
    fn hand_25_joint_pose_tracking_and_controller_events() {
        let mut tracker = XrInputTracker::new();
        tracker.upsert_source(XrInputSource::new_hand(1, XrHandedness::Right));
        tracker.upsert_source(XrInputSource::new_controller(2, XrHandedness::Left));
        assert_eq!(tracker.len(), 2);

        // Populate all 25 joints along a simple kinematic fan
        for joint in XrHandJoint::ALL {
            let idx = joint.index() as f32;
            let pos = [idx * 0.01, 1.2, -0.35];
            let ok = tracker.update_hand_joint(
                1,
                joint,
                XrRigidTransform::from_translation(pos),
                0.009,
                None,
            );
            assert!(ok);
        }

        let hand = tracker.get(1).unwrap().hand.unwrap();
        assert!(hand.is_complete());
        assert_eq!(hand.tracked_count(), XR_HAND_JOINT_COUNT);
        assert_eq!(XrHandJoint::Wrist.parent(), None);
        assert_eq!(
            XrHandJoint::IndexFingerTip.parent(),
            Some(XrHandJoint::IndexFingerPhalanxDistal)
        );
        assert_eq!(XrHandJoint::from_index(24), Some(XrHandJoint::PinkyFingerTip));
        assert_eq!(XrHandJoint::from_index(25), None);

        // Move thumb tip close to index tip (1 cm) -> triggers pinch + SelectStart
        let index_pos = hand.joint(XrHandJoint::IndexFingerTip).transform.position;
        tracker.update_hand_joint(
            1,
            XrHandJoint::ThumbTip,
            XrRigidTransform::from_translation([index_pos[0] + 0.01, index_pos[1], index_pos[2]]),
            0.008,
            Some(0.02),
        );
        assert!(tracker.get(1).unwrap().hand.unwrap().is_pinching(0.02));
        assert!(tracker.get(1).unwrap().select_pressed);

        // Release pinch (8 cm apart) -> triggers Select + SelectEnd
        tracker.update_hand_joint(
            1,
            XrHandJoint::ThumbTip,
            XrRigidTransform::from_translation([index_pos[0] + 0.08, index_pos[1], index_pos[2]]),
            0.008,
            Some(0.02),
        );
        assert!(!tracker.get(1).unwrap().select_pressed);

        // Controller squeeze press & release
        assert!(tracker.update_actions(2, false, true));
        assert!(tracker.update_actions(2, false, false));

        let events = tracker.drain_events();
        assert_eq!(
            events,
            vec![
                XrInputEvent {
                    source_id: 1,
                    handedness: XrHandedness::Right,
                    kind: XrInputEventKind::SelectStart,
                },
                XrInputEvent {
                    source_id: 1,
                    handedness: XrHandedness::Right,
                    kind: XrInputEventKind::Select,
                },
                XrInputEvent {
                    source_id: 1,
                    handedness: XrHandedness::Right,
                    kind: XrInputEventKind::SelectEnd,
                },
                XrInputEvent {
                    source_id: 2,
                    handedness: XrHandedness::Left,
                    kind: XrInputEventKind::SqueezeStart,
                },
                XrInputEvent {
                    source_id: 2,
                    handedness: XrHandedness::Left,
                    kind: XrInputEventKind::Squeeze,
                },
                XrInputEvent {
                    source_id: 2,
                    handedness: XrHandedness::Left,
                    kind: XrInputEventKind::SqueezeEnd,
                },
            ]
        );

        // Transforming a hand pose into another reference space preserves pinch distance
        let shift = XrRigidTransform::new([0.0, 1.6, 0.0], quat_from_axis_angle([0.0, 1.0, 0.0], PI));
        let orig = tracker.get(1).unwrap().hand.unwrap();
        let shifted = orig.transformed(&shift);
        assert!(approx_eq(
            orig.pinch_distance().unwrap(),
            shifted.pinch_distance().unwrap(),
            1e-5
        ));
    }
}
