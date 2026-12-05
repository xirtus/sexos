// SPDX-License-Identifier: GPL-3.0-only
//! 3D Rigging Constraint Stack & Analytic 2-Bone Inverse Kinematics for Polyamour.
//!
//! Reuses [`crate::armature`] quaternion (`[x, y, z, w]`) and [`BonePose`]
//! conventions. Provides:
//! - [`solve_two_bone_ik`]: Analytic law-of-cosines 2-bone IK solver with
//!   pole-vector bend-plane control, configurable stretch clamping, and
//!   graceful full-extension clamping for unreachable targets.
//! - [`RigConstraint::LookAt`] / [`RigConstraint::TrackTo`]: Up-stabilized
//!   aim and shortest-arc damped track constraints.
//! - [`RigConstraint::CopyTransform`]: Per-channel position, rotation (SLERP),
//!   and scale influence blending (`Replace` or `Add`).
//! - [`RigConstraint::LimitLocation`] and [`RigConstraint::LimitRotation`]:
//!   Axis-wise positional and Euler XYZ rotational clamping constraints.
//! - [`ConstraintStack`]: Ordered, influence-weighted constraint evaluation
//!   stack over [`BonePose`].

use crate::armature::{
    quat_from_axis_angle, quat_mul, quat_normalize, quat_slerp, BonePose, Quat, QUAT_IDENTITY,
};

// ---------------------------------------------------------------------------
// 3D Vector & Quaternion Math Helpers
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
fn v_lerp(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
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
    if l > 1e-7 {
        v_scale(a, 1.0 / l)
    } else {
        fallback
    }
}

/// Pick any deterministic unit vector orthogonal to unit vector `u`.
fn orthogonal_unit(u: [f32; 3]) -> [f32; 3] {
    let hint = if u[1].abs() < 0.9 {
        [0.0, 1.0, 0.0]
    } else {
        [1.0, 0.0, 0.0]
    };
    v_normalize_or(v_cross(u, hint), [1.0, 0.0, 0.0])
}

/// Rotate a 3D vector `v` by unit quaternion `q` (`[x, y, z, w]`).
#[inline]
pub fn quat_rotate_vec(q: Quat, v: [f32; 3]) -> [f32; 3] {
    let q = quat_normalize(q);
    let qv = [q[0], q[1], q[2]];
    let t = v_scale(v_cross(qv, v), 2.0);
    v_add(v_add(v, v_scale(t, q[3])), v_cross(qv, t))
}

/// Compute shortest-arc unit quaternion rotating direction `from` onto `to`.
pub fn quat_from_two_vectors(from: [f32; 3], to: [f32; 3]) -> Quat {
    let f = v_normalize_or(from, [0.0, 1.0, 0.0]);
    let t = v_normalize_or(to, [0.0, 1.0, 0.0]);
    let d = v_dot(f, t).clamp(-1.0, 1.0);
    if d > 1.0 - 1e-6 {
        return QUAT_IDENTITY;
    }
    if d < -1.0 + 1e-6 {
        let axis = orthogonal_unit(f);
        return quat_from_axis_angle(axis, std::f32::consts::PI);
    }
    let c = v_cross(f, t);
    let w = 1.0 + d;
    quat_normalize([c[0], c[1], c[2], w])
}

/// Convert a right-handed orthonormal 3×3 basis (columns `col0`, `col1`, `col2`)
/// into a unit quaternion `[x, y, z, w]` matching [`crate::armature::mat4_from_trs`].
pub fn quat_from_basis(col0: [f32; 3], col1: [f32; 3], col2: [f32; 3]) -> Quat {
    let m00 = col0[0];
    let m10 = col0[1];
    let m20 = col0[2];
    let m01 = col1[0];
    let m11 = col1[1];
    let m21 = col1[2];
    let m02 = col2[0];
    let m12 = col2[1];
    let m22 = col2[2];

    let trace = m00 + m11 + m22;
    let q = if trace > 0.0 {
        let s = (trace + 1.0).sqrt() * 2.0;
        [
            (m21 - m12) / s,
            (m02 - m20) / s,
            (m10 - m01) / s,
            0.25 * s,
        ]
    } else if m00 > m11 && m00 > m22 {
        let s = (1.0 + m00 - m11 - m22).sqrt() * 2.0;
        [
            0.25 * s,
            (m01 + m10) / s,
            (m02 + m20) / s,
            (m21 - m12) / s,
        ]
    } else if m11 > m22 {
        let s = (1.0 + m11 - m00 - m22).sqrt() * 2.0;
        [
            (m01 + m10) / s,
            0.25 * s,
            (m12 + m21) / s,
            (m02 - m20) / s,
        ]
    } else {
        let s = (1.0 + m22 - m00 - m11).sqrt() * 2.0;
        [
            (m02 + m20) / s,
            (m12 + m21) / s,
            0.25 * s,
            (m10 - m01) / s,
        ]
    };
    quat_normalize(q)
}

/// Convert a unit quaternion into extrinsic XYZ Euler angles `[rx, ry, rz]` (radians)
/// corresponding to `R = Rz(rz) * Ry(ry) * Rx(rx)`.
pub fn quat_to_euler_xyz(q: Quat) -> [f32; 3] {
    let [x, y, z, w] = quat_normalize(q);
    let sin_y = (2.0 * (w * y - x * z)).clamp(-1.0, 1.0);
    if sin_y.abs() >= 0.999_999 {
        let ry = sin_y.signum() * std::f32::consts::FRAC_PI_2;
        let m01 = 2.0 * (x * y - w * z);
        let m11 = 1.0 - 2.0 * (x * x + z * z);
        let rz = (-m01).atan2(m11);
        [0.0, ry, rz]
    } else {
        let rx = (2.0 * (w * x + y * z)).atan2(1.0 - 2.0 * (x * x + y * y));
        let ry = sin_y.asin();
        let rz = (2.0 * (w * z + x * y)).atan2(1.0 - 2.0 * (y * y + z * z));
        [rx, ry, rz]
    }
}

/// Construct a unit quaternion from extrinsic XYZ Euler angles `[rx, ry, rz]` (radians):
/// `Rz(rz) * Ry(ry) * Rx(rx)`.
pub fn quat_from_euler_xyz(euler: [f32; 3]) -> Quat {
    let qx = quat_from_axis_angle([1.0, 0.0, 0.0], euler[0]);
    let qy = quat_from_axis_angle([0.0, 1.0, 0.0], euler[1]);
    let qz = quat_from_axis_angle([0.0, 0.0, 1.0], euler[2]);
    quat_normalize(quat_mul(qz, quat_mul(qy, qx)))
}

/// Build a rotation quaternion that maps `(local_primary, local_secondary)` onto
/// `(world_primary, world_secondary)` (both orthonormalized right-handed frames).
fn quat_align_frame(
    local_primary: [f32; 3],
    local_secondary: [f32; 3],
    world_primary: [f32; 3],
    world_secondary: [f32; 3],
) -> Quat {
    let lp = v_normalize_or(local_primary, [0.0, 1.0, 0.0]);
    let ls_proj = v_sub(local_secondary, v_scale(lp, v_dot(local_secondary, lp)));
    let ls = if v_len_sq(ls_proj) > 1e-10 {
        v_normalize_or(ls_proj, orthogonal_unit(lp))
    } else {
        orthogonal_unit(lp)
    };
    let lt = v_normalize_or(v_cross(lp, ls), [0.0, 0.0, 1.0]);

    let wp = v_normalize_or(world_primary, [0.0, 1.0, 0.0]);
    let ws_proj = v_sub(world_secondary, v_scale(wp, v_dot(world_secondary, wp)));
    let ws = if v_len_sq(ws_proj) > 1e-10 {
        v_normalize_or(ws_proj, orthogonal_unit(wp))
    } else {
        orthogonal_unit(wp)
    };
    let wt = v_normalize_or(v_cross(wp, ws), [0.0, 0.0, 1.0]);

    // R = W * L^T  =>  col_i(R) = wp * lp[i] + ws * ls[i] + wt * lt[i]
    let col = |i: usize| {
        v_add(
            v_add(v_scale(wp, lp[i]), v_scale(ws, ls[i])),
            v_scale(wt, lt[i]),
        )
    };
    quat_from_basis(col(0), col(1), col(2))
}

// ---------------------------------------------------------------------------
// Analytic 2-Bone Inverse Kinematics
// ---------------------------------------------------------------------------

/// Input parameters for [`solve_two_bone_ik`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TwoBoneIkInput {
    /// World-space position of the root joint (e.g., shoulder or hip).
    pub root_pos: [f32; 3],
    /// Rest length of the upper bone (root -> mid joint).
    pub upper_len: f32,
    /// Rest length of the lower bone (mid joint -> end effector).
    pub lower_len: f32,
    /// Desired world-space position of the end effector (e.g., wrist or ankle).
    pub target_pos: [f32; 3],
    /// World-space pole target defining the bend plane (elbow/knee direction).
    pub pole_target: [f32; 3],
    /// Maximum uniform stretch multiplier (`1.0` = rigid/no stretch, `> 1.0` allows stretching).
    pub max_stretch: f32,
    /// Rest-pose forward direction of the bones in local space (e.g. `[0.0, 1.0, 0.0]`).
    pub bone_axis: [f32; 3],
}

impl TwoBoneIkInput {
    /// Construct a rigid (`max_stretch = 1.0`) 2-bone IK input using Blender's `+Y` bone axis.
    pub fn new(
        root_pos: [f32; 3],
        upper_len: f32,
        lower_len: f32,
        target_pos: [f32; 3],
        pole_target: [f32; 3],
    ) -> Self {
        Self {
            root_pos,
            upper_len,
            lower_len,
            target_pos,
            pole_target,
            max_stretch: 1.0,
            bone_axis: [0.0, 1.0, 0.0],
        }
    }

    pub fn with_max_stretch(mut self, max_stretch: f32) -> Self {
        self.max_stretch = max_stretch.max(1.0);
        self
    }

    pub fn with_bone_axis(mut self, bone_axis: [f32; 3]) -> Self {
        self.bone_axis = bone_axis;
        self
    }
}

/// Solved world-space orientations and joint positions from [`solve_two_bone_ik`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TwoBoneIkSolution {
    /// World-space orientation of the upper bone (`quat_rotate_vec(upper_rot, bone_axis) == upper_dir`).
    pub upper_rot: Quat,
    /// World-space orientation of the lower bone (`quat_rotate_vec(lower_rot, bone_axis) == lower_dir`).
    pub lower_rot: Quat,
    /// World-space position of the mid joint (elbow / knee).
    pub mid_pos: [f32; 3],
    /// World-space position of the end effector.
    pub end_pos: [f32; 3],
    /// Actual uniform stretch factor applied (`>= 1.0`).
    pub stretch_factor: f32,
    /// `true` if the target lay outside the reachable shell and was gracefully clamped.
    pub clamped: bool,
}

/// Analytic 2-bone Inverse Kinematics solver using the law of cosines.
///
/// Guarantees:
/// - `mid_pos` bends toward `pole_target` inside the plane spanned by
///   `(root_pos, target_pos, pole_target)`.
/// - Reachable targets converge to machine precision (`< 1e-5`).
/// - Targets beyond `upper_len + lower_len` stretch up to `max_stretch` and
///   then gracefully extend straight toward `target_pos` without `NaN`s.
pub fn solve_two_bone_ik(input: &TwoBoneIkInput) -> TwoBoneIkSolution {
    let base_l1 = input.upper_len.max(1e-6);
    let base_l2 = input.lower_len.max(1e-6);
    let bone_axis = v_normalize_or(input.bone_axis, [0.0, 1.0, 0.0]);
    let local_ref = orthogonal_unit(bone_axis);

    let to_target = v_sub(input.target_pos, input.root_pos);
    let dist = v_len(to_target);

    // Direction from root to target (graceful fallback when target == root).
    let target_dir = if dist > 1e-6 {
        v_scale(to_target, 1.0 / dist)
    } else {
        let to_pole = v_sub(input.pole_target, input.root_pos);
        v_normalize_or(to_pole, bone_axis)
    };

    // Orthonormal pole direction lying in the (root, target, pole) plane.
    let to_pole = v_sub(input.pole_target, input.root_pos);
    let pole_proj = v_sub(to_pole, v_scale(target_dir, v_dot(to_pole, target_dir)));
    let pole_dir = if v_len_sq(pole_proj) > 1e-10 {
        v_normalize_or(pole_proj, orthogonal_unit(target_dir))
    } else {
        orthogonal_unit(target_dir)
    };
    let plane_normal = v_normalize_or(v_cross(target_dir, pole_dir), orthogonal_unit(target_dir));

    // Stretch clamping.
    let max_stretch = input.max_stretch.max(1.0);
    let base_max_reach = base_l1 + base_l2;
    let stretch_factor = if dist > base_max_reach && max_stretch > 1.0 {
        (dist / base_max_reach).min(max_stretch)
    } else {
        1.0
    };
    let l1 = base_l1 * stretch_factor;
    let l2 = base_l2 * stretch_factor;
    let max_reach = l1 + l2;
    let min_reach = (l1 - l2).abs() + 1e-5;

    let clamped = dist > max_reach || dist < min_reach;

    let (mid_pos, end_pos) = if dist >= max_reach - 1e-6 {
        // Gracefully extend fully straight along target_dir.
        let mid = v_add(input.root_pos, v_scale(target_dir, l1));
        let end = v_add(input.root_pos, v_scale(target_dir, max_reach));
        (mid, end)
    } else {
        let d = dist.clamp(min_reach, max_reach);
        // Law of cosines for the angle at root_pos between target_dir and upper bone.
        let cos_a = ((l1 * l1 + d * d - l2 * l2) / (2.0 * l1 * d)).clamp(-1.0, 1.0);
        let sin_a = (1.0 - cos_a * cos_a).max(0.0).sqrt();

        let mid = v_add(
            input.root_pos,
            v_add(v_scale(target_dir, l1 * cos_a), v_scale(pole_dir, l1 * sin_a)),
        );
        let end = v_add(input.root_pos, v_scale(target_dir, d));
        (mid, end)
    };

    let upper_dir = v_normalize_or(v_sub(mid_pos, input.root_pos), target_dir);
    let lower_dir = v_normalize_or(v_sub(end_pos, mid_pos), target_dir);

    let upper_rot = quat_align_frame(bone_axis, local_ref, upper_dir, plane_normal);
    let lower_rot = quat_align_frame(bone_axis, local_ref, lower_dir, plane_normal);

    TwoBoneIkSolution {
        upper_rot,
        lower_rot,
        mid_pos,
        end_pos,
        stretch_factor,
        clamped,
    }
}

// ---------------------------------------------------------------------------
// Constraint Types & Stack
// ---------------------------------------------------------------------------

/// Cardinal local axis for aim / tracking constraints.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AimAxis {
    PosX,
    NegX,
    PosY,
    NegY,
    PosZ,
    NegZ,
}

impl AimAxis {
    #[inline]
    pub const fn as_vec(self) -> [f32; 3] {
        match self {
            AimAxis::PosX => [1.0, 0.0, 0.0],
            AimAxis::NegX => [-1.0, 0.0, 0.0],
            AimAxis::PosY => [0.0, 1.0, 0.0],
            AimAxis::NegY => [0.0, -1.0, 0.0],
            AimAxis::PosZ => [0.0, 0.0, 1.0],
            AimAxis::NegZ => [0.0, 0.0, -1.0],
        }
    }
}

/// How [`CopyTransformConfig`] combines target components onto the constrained pose.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CopyMixMode {
    /// Blend directly toward target (lerp for position/scale, SLERP for rotation).
    Replace,
    /// Add target delta onto current pose (`pos + target.pos * w`, `rot * slerp(I, target.rot, w)`).
    Add,
}

/// Configuration for [`RigConstraint::LookAt`] (full up-vector stabilized aim).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LookAtConfig {
    /// World-space point to aim toward.
    pub target_pos: [f32; 3],
    /// Local axis that should point at `target_pos`.
    pub track_axis: AimAxis,
    /// Local axis kept aligned with `world_up`.
    pub up_axis: AimAxis,
    /// World-space up reference vector.
    pub world_up: [f32; 3],
    /// Damping factor in `[0.0, 1.0)`: `0.0` = instant aim, higher values damp rotation response.
    pub damping: f32,
}

impl LookAtConfig {
    pub fn new(target_pos: [f32; 3], track_axis: AimAxis, up_axis: AimAxis) -> Self {
        Self {
            target_pos,
            track_axis,
            up_axis,
            world_up: [0.0, 1.0, 0.0],
            damping: 0.0,
        }
    }

    pub fn with_world_up(mut self, world_up: [f32; 3]) -> Self {
        self.world_up = world_up;
        self
    }

    pub fn with_damping(mut self, damping: f32) -> Self {
        self.damping = damping.clamp(0.0, 0.999);
        self
    }
}

/// Configuration for [`RigConstraint::TrackTo`] (damped shortest-arc aim with zero twist).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TrackToConfig {
    /// World-space point to track toward.
    pub target_pos: [f32; 3],
    /// Local axis that should point at `target_pos`.
    pub track_axis: AimAxis,
    /// Damping factor in `[0.0, 1.0)`: `0.0` = full tracking, `0.5` = half-way damped SLERP.
    pub damping: f32,
}

impl TrackToConfig {
    pub fn new(target_pos: [f32; 3], track_axis: AimAxis) -> Self {
        Self {
            target_pos,
            track_axis,
            damping: 0.0,
        }
    }

    pub fn with_damping(mut self, damping: f32) -> Self {
        self.damping = damping.clamp(0.0, 0.999);
        self
    }
}

/// Configuration for [`RigConstraint::CopyTransform`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CopyTransformConfig {
    pub target: BonePose,
    pub pos_influence: f32,
    pub rot_influence: f32,
    pub scale_influence: f32,
    pub mix_mode: CopyMixMode,
}

impl CopyTransformConfig {
    pub fn new(target: BonePose) -> Self {
        Self {
            target,
            pos_influence: 1.0,
            rot_influence: 1.0,
            scale_influence: 1.0,
            mix_mode: CopyMixMode::Replace,
        }
    }

    pub fn with_channel_influences(
        mut self,
        pos_influence: f32,
        rot_influence: f32,
        scale_influence: f32,
    ) -> Self {
        self.pos_influence = pos_influence.clamp(0.0, 1.0);
        self.rot_influence = rot_influence.clamp(0.0, 1.0);
        self.scale_influence = scale_influence.clamp(0.0, 1.0);
        self
    }

    pub fn with_mix_mode(mut self, mix_mode: CopyMixMode) -> Self {
        self.mix_mode = mix_mode;
        self
    }
}

/// Axis-wise min/max clamping for [`RigConstraint::LimitLocation`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LimitLocationConfig {
    pub min: [Option<f32>; 3],
    pub max: [Option<f32>; 3],
}

impl LimitLocationConfig {
    pub fn new(min: [Option<f32>; 3], max: [Option<f32>; 3]) -> Self {
        Self { min, max }
    }
}

/// Axis-wise Euler XYZ min/max clamping (in radians) for [`RigConstraint::LimitRotation`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LimitRotationConfig {
    pub min_rad: [Option<f32>; 3],
    pub max_rad: [Option<f32>; 3],
}

impl LimitRotationConfig {
    pub fn new(min_rad: [Option<f32>; 3], max_rad: [Option<f32>; 3]) -> Self {
        Self { min_rad, max_rad }
    }
}

/// Supported 3D rigging constraints evaluated by [`ConstraintStack`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RigConstraint {
    /// Up-vector stabilized aim toward a target point.
    LookAt(LookAtConfig),
    /// Shortest-arc damped track aiming a local axis at a target point.
    TrackTo(TrackToConfig),
    /// Copy position, rotation, and/or scale from another [`BonePose`].
    CopyTransform(CopyTransformConfig),
    /// Clamp bone position per axis.
    LimitLocation(LimitLocationConfig),
    /// Clamp bone Euler XYZ rotation (in radians) per axis.
    LimitRotation(LimitRotationConfig),
}

impl RigConstraint {
    /// Evaluate this single constraint against `pose` with overall `influence` in `[0.0, 1.0]`.
    pub fn apply(&self, pose: BonePose, influence: f32) -> BonePose {
        let inf = influence.clamp(0.0, 1.0);
        if inf <= 0.0 {
            return pose;
        }

        match *self {
            RigConstraint::LookAt(cfg) => {
                let to_target = v_sub(cfg.target_pos, pose.pos);
                if v_len_sq(to_target) <= 1e-12 {
                    return pose;
                }
                let aim_dir = v_normalize_or(to_target, cfg.track_axis.as_vec());
                let target_rot = quat_align_frame(
                    cfg.track_axis.as_vec(),
                    cfg.up_axis.as_vec(),
                    aim_dir,
                    cfg.world_up,
                );
                let eff = (inf * (1.0 - cfg.damping.clamp(0.0, 0.999))).clamp(0.0, 1.0);
                BonePose {
                    rot: quat_slerp(pose.rot, target_rot, eff),
                    ..pose
                }
            }
            RigConstraint::TrackTo(cfg) => {
                let to_target = v_sub(cfg.target_pos, pose.pos);
                if v_len_sq(to_target) <= 1e-12 {
                    return pose;
                }
                let aim_dir = v_normalize_or(to_target, cfg.track_axis.as_vec());
                let cur_axis = quat_rotate_vec(pose.rot, cfg.track_axis.as_vec());
                let delta = quat_from_two_vectors(cur_axis, aim_dir);
                let target_rot = quat_normalize(quat_mul(delta, pose.rot));
                let eff = (inf * (1.0 - cfg.damping.clamp(0.0, 0.999))).clamp(0.0, 1.0);
                BonePose {
                    rot: quat_slerp(pose.rot, target_rot, eff),
                    ..pose
                }
            }
            RigConstraint::CopyTransform(cfg) => {
                let wp = (inf * cfg.pos_influence).clamp(0.0, 1.0);
                let wr = (inf * cfg.rot_influence).clamp(0.0, 1.0);
                let ws = (inf * cfg.scale_influence).clamp(0.0, 1.0);

                match cfg.mix_mode {
                    CopyMixMode::Replace => BonePose {
                        pos: v_lerp(pose.pos, cfg.target.pos, wp),
                        rot: quat_slerp(pose.rot, cfg.target.rot, wr),
                        scale: v_lerp(pose.scale, cfg.target.scale, ws),
                    },
                    CopyMixMode::Add => {
                        let rot_delta = quat_slerp(QUAT_IDENTITY, cfg.target.rot, wr);
                        BonePose {
                            pos: v_add(pose.pos, v_scale(cfg.target.pos, wp)),
                            rot: quat_normalize(quat_mul(pose.rot, rot_delta)),
                            scale: [
                                pose.scale[0] * (1.0 - ws + cfg.target.scale[0] * ws),
                                pose.scale[1] * (1.0 - ws + cfg.target.scale[1] * ws),
                                pose.scale[2] * (1.0 - ws + cfg.target.scale[2] * ws),
                            ],
                        }
                    }
                }
            }
            RigConstraint::LimitLocation(cfg) => {
                let mut clamped = pose.pos;
                for i in 0..3 {
                    if let Some(lo) = cfg.min[i] {
                        if clamped[i] < lo {
                            clamped[i] = lo;
                        }
                    }
                    if let Some(hi) = cfg.max[i] {
                        if clamped[i] > hi {
                            clamped[i] = hi;
                        }
                    }
                }
                BonePose {
                    pos: v_lerp(pose.pos, clamped, inf),
                    ..pose
                }
            }
            RigConstraint::LimitRotation(cfg) => {
                let mut euler = quat_to_euler_xyz(pose.rot);
                for i in 0..3 {
                    if let Some(lo) = cfg.min_rad[i] {
                        if euler[i] < lo {
                            euler[i] = lo;
                        }
                    }
                    if let Some(hi) = cfg.max_rad[i] {
                        if euler[i] > hi {
                            euler[i] = hi;
                        }
                    }
                }
                let clamped_rot = quat_from_euler_xyz(euler);
                BonePose {
                    rot: quat_slerp(pose.rot, clamped_rot, inf),
                    ..pose
                }
            }
        }
    }
}

/// Named, toggleable entry inside a [`ConstraintStack`].
#[derive(Clone, Debug, PartialEq)]
pub struct ConstraintEntry {
    pub name: String,
    pub enabled: bool,
    pub influence: f32,
    pub constraint: RigConstraint,
}

/// Ordered stack of [`RigConstraint`]s evaluated sequentially on a [`BonePose`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ConstraintStack {
    pub entries: Vec<ConstraintEntry>,
}

impl ConstraintStack {
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    /// Push an enabled constraint with `influence` in `[0.0, 1.0]`.
    pub fn push(
        &mut self,
        name: impl Into<String>,
        constraint: RigConstraint,
        influence: f32,
    ) {
        self.entries.push(ConstraintEntry {
            name: name.into(),
            enabled: true,
            influence: influence.clamp(0.0, 1.0),
            constraint,
        });
    }

    /// Evaluate all enabled constraints in order starting from `initial`.
    pub fn evaluate(&self, initial: BonePose) -> BonePose {
        let mut pose = initial;
        for entry in &self.entries {
            if entry.enabled && entry.influence > 0.0 {
                pose = entry.constraint.apply(pose, entry.influence);
            }
        }
        pose
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::{FRAC_PI_2, FRAC_PI_4};

    #[test]
    fn two_bone_ik_converges_and_aligns_with_pole_plane() {
        let root = [1.0, 2.0, -0.5];
        let upper_len = 2.5;
        let lower_len = 2.0;
        let target = [3.2, 3.4, 1.1];
        let pole = [1.0, 5.0, -2.0];

        let input = TwoBoneIkInput::new(root, upper_len, lower_len, target, pole);
        let sol = solve_two_bone_ik(&input);

        assert!(!sol.clamped);
        assert!((sol.stretch_factor - 1.0).abs() < 1e-6);

        // End-effector convergence within 1e-4.
        let end_err = v_len(v_sub(sol.end_pos, target));
        assert!(end_err < 1e-4, "IK end-effector error too large: {end_err}");

        // Bone lengths preserved exactly via FK reconstruction using solved orientations.
        let fk_mid = v_add(root, v_scale(quat_rotate_vec(sol.upper_rot, input.bone_axis), upper_len));
        let fk_end = v_add(fk_mid, v_scale(quat_rotate_vec(sol.lower_rot, input.bone_axis), lower_len));
        assert!(v_len(v_sub(fk_mid, sol.mid_pos)) < 1e-4);
        assert!(v_len(v_sub(fk_end, target)) < 1e-4);

        // Pole-vector plane alignment: mid_pos lies in plane (root, target, pole)
        // and bends on the +pole side of the root->target line.
        let to_target = v_sub(target, root);
        let to_pole = v_sub(pole, root);
        let plane_normal = v_normalize_or(v_cross(to_target, to_pole), [0.0, 0.0, 1.0]);
        let to_mid = v_sub(sol.mid_pos, root);
        let out_of_plane = v_dot(to_mid, plane_normal).abs();
        assert!(
            out_of_plane < 1e-4,
            "mid joint deviated from pole plane by {out_of_plane}"
        );

        let target_dir = v_normalize_or(to_target, [1.0, 0.0, 0.0]);
        let pole_perp = v_sub(to_pole, v_scale(target_dir, v_dot(to_pole, target_dir)));
        assert!(
            v_dot(to_mid, pole_perp) > 0.0,
            "mid joint bent away from pole target"
        );
    }

    #[test]
    fn two_bone_ik_unreachable_graceful_extension_and_stretch_clamp() {
        let root = [0.0, 0.0, 0.0];
        let upper_len = 2.0;
        let lower_len = 1.5;
        let far_target = [10.0, 0.0, 0.0];
        let pole = [0.0, 5.0, 0.0];

        // Rigid (no stretch): extends straight along +X to distance 3.5.
        let rigid_in = TwoBoneIkInput::new(root, upper_len, lower_len, far_target, pole);
        let rigid_sol = solve_two_bone_ik(&rigid_in);
        assert!(rigid_sol.clamped);
        assert!((rigid_sol.stretch_factor - 1.0).abs() < 1e-6);
        assert!(v_len(v_sub(rigid_sol.mid_pos, [2.0, 0.0, 0.0])) < 1e-4);
        assert!(v_len(v_sub(rigid_sol.end_pos, [3.5, 0.0, 0.0])) < 1e-4);

        // With max_stretch = 1.5: stretches to 3.5 * 1.5 = 5.25 along +X, then clamps.
        let stretch_in = rigid_in.with_max_stretch(1.5);
        let stretch_sol = solve_two_bone_ik(&stretch_in);
        assert!(stretch_sol.clamped);
        assert!((stretch_sol.stretch_factor - 1.5).abs() < 1e-5);
        assert!(v_len(v_sub(stretch_sol.end_pos, [5.25, 0.0, 0.0])) < 1e-4);
    }

    #[test]
    fn look_at_and_damped_track_aim_constraints() {
        let pose = BonePose::new([0.0, 0.0, 0.0], QUAT_IDENTITY, [1.0, 1.0, 1.0]);
        let target = [3.0, 4.0, 0.0];
        let expected_dir = v_normalize_or(target, [0.0, 1.0, 0.0]);

        // Full LookAt aligns +Z with target and keeps +Y in the plane of world +Y.
        let look_at = RigConstraint::LookAt(LookAtConfig::new(
            target,
            AimAxis::PosZ,
            AimAxis::PosY,
        ));
        let aimed = look_at.apply(pose, 1.0);
        let world_z = quat_rotate_vec(aimed.rot, [0.0, 0.0, 1.0]);
        assert!(v_len(v_sub(world_z, expected_dir)) < 1e-4);

        // Damped TrackTo with damping = 0.5 rotates halfway toward target.
        let track = RigConstraint::TrackTo(
            TrackToConfig::new([1.0, 0.0, 0.0], AimAxis::PosY).with_damping(0.5),
        );
        let half = track.apply(pose, 1.0);
        let world_y = quat_rotate_vec(half.rot, [0.0, 1.0, 0.0]);
        let expected_45 = [FRAC_PI_4.sin(), FRAC_PI_4.cos(), 0.0];
        assert!(
            v_len(v_sub(world_y, expected_45)) < 1e-4,
            "expected ~45deg damped track, got {world_y:?}"
        );
    }

    #[test]
    fn copy_transform_and_limit_constraints_in_stack() {
        let initial = BonePose::new([0.0, 0.0, 0.0], QUAT_IDENTITY, [1.0, 1.0, 1.0]);
        let target_pose = BonePose::new(
            [10.0, -4.0, 6.0],
            quat_from_euler_xyz([0.0, 0.0, FRAC_PI_2]),
            [2.0, 2.0, 2.0],
        );

        let mut stack = ConstraintStack::new();
        // Copy 50% position, 100% rotation, 50% scale -> pos = [5, -2, 3], rot = 90deg Z, scale = [1.5, 1.5, 1.5].
        stack.push(
            "copy_target",
            RigConstraint::CopyTransform(
                CopyTransformConfig::new(target_pose).with_channel_influences(0.5, 1.0, 0.5),
            ),
            1.0,
        );
        // Clamp X to [0, 3], Y to [-1, 1], leave Z unclamped.
        stack.push(
            "limit_loc",
            RigConstraint::LimitLocation(LimitLocationConfig::new(
                [Some(0.0), Some(-1.0), None],
                [Some(3.0), Some(1.0), None],
            )),
            1.0,
        );
        // Clamp Z rotation to [-pi/4, pi/4].
        stack.push(
            "limit_rot",
            RigConstraint::LimitRotation(LimitRotationConfig::new(
                [None, None, Some(-FRAC_PI_4)],
                [None, None, Some(FRAC_PI_4)],
            )),
            1.0,
        );

        let result = stack.evaluate(initial);
        assert!(v_len(v_sub(result.pos, [3.0, -1.0, 3.0])) < 1e-4);
        assert!(v_len(v_sub(result.scale, [1.5, 1.5, 1.5])) < 1e-4);

        let euler = quat_to_euler_xyz(result.rot);
        assert!(
            (euler[2] - FRAC_PI_4).abs() < 1e-4,
            "expected Z rotation clamped to pi/4, got {}",
            euler[2]
        );
    }
}
