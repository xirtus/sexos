// SPDX-License-Identifier: GPL-3.0-only
//! Skeletal Armature, Forward Kinematics, Quaternion SLERP Keyframes &
//! Linear-Blend Vertex Skinning for Polyamour.
//!
//! Pure-Rust, glTF-compatible conventions:
//! - Quaternions are `[x, y, z, w]` (unit length).
//! - 4×4 matrices are column-major `[[f32; 4]; 4]` (`m[col][row]`).
//! - [`Skeleton`] stores [`Bone`]s with parent hierarchy, rest pose, and
//!   inverse bind matrices (`inv_bind_mat`).
//! - [`Skeleton::evaluate_pose`] evaluates hierarchical world-space bone
//!   transforms via forward kinematics (handling arbitrary bone ordering with
//!   cycle protection).
//! - [`RotationChannel`] / [`TranslationChannel`] / [`AnimationClip`] provide
//!   quaternion SLERP and linear keyframe channel evaluation.
//! - [`skin_vertices`] performs linear-blend skinning with up to 4 normalized
//!   bone weights per vertex.

/// Unit quaternion in `[x, y, z, w]` order (glTF 2.0 convention).
pub type Quat = [f32; 4];

/// Column-major 4×4 matrix (`m[col][row]`, glTF 2.0 / OpenGL convention).
pub type Mat4 = [[f32; 4]; 4];

/// Identity quaternion `[0, 0, 0, 1]`.
pub const QUAT_IDENTITY: Quat = [0.0, 0.0, 0.0, 1.0];

/// Identity 4×4 matrix.
pub const MAT4_IDENTITY: Mat4 = [
    [1.0, 0.0, 0.0, 0.0],
    [0.0, 1.0, 0.0, 0.0],
    [0.0, 0.0, 1.0, 0.0],
    [0.0, 0.0, 0.0, 1.0],
];

// ---------------------------------------------------------------------------
// Quaternion & Matrix Math
// ---------------------------------------------------------------------------

/// Normalize a quaternion to unit length (falling back to identity if zero).
#[inline]
pub fn quat_normalize(q: Quat) -> Quat {
    let len_sq = q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3];
    if len_sq > 1e-12 {
        let inv = len_sq.sqrt().recip();
        [q[0] * inv, q[1] * inv, q[2] * inv, q[3] * inv]
    } else {
        QUAT_IDENTITY
    }
}

/// Hamilton product `a * b`.
#[inline]
pub fn quat_mul(a: Quat, b: Quat) -> Quat {
    [
        a[3] * b[0] + a[0] * b[3] + a[1] * b[2] - a[2] * b[1],
        a[3] * b[1] - a[0] * b[2] + a[1] * b[3] + a[2] * b[0],
        a[3] * b[2] + a[0] * b[1] - a[1] * b[0] + a[2] * b[3],
        a[3] * b[3] - a[0] * b[0] - a[1] * b[1] - a[2] * b[2],
    ]
}

/// Construct a unit quaternion from an `axis` and `angle_rad`.
pub fn quat_from_axis_angle(axis: [f32; 3], angle_rad: f32) -> Quat {
    let len_sq = axis[0] * axis[0] + axis[1] * axis[1] + axis[2] * axis[2];
    if len_sq <= 1e-12 {
        return QUAT_IDENTITY;
    }
    let inv = len_sq.sqrt().recip();
    let half = 0.5 * angle_rad;
    let s = half.sin();
    let c = half.cos();
    [axis[0] * inv * s, axis[1] * inv * s, axis[2] * inv * s, c]
}

/// Spherical linear interpolation (shortest-path SLERP) between unit
/// quaternions `a` and `b` at parameter `t` in `[0, 1]`.
pub fn quat_slerp(a: Quat, b: Quat, t: f32) -> Quat {
    let a = quat_normalize(a);
    let mut b = quat_normalize(b);
    let t = t.clamp(0.0, 1.0);

    let mut dot = a[0] * b[0] + a[1] * b[1] + a[2] * b[2] + a[3] * b[3];
    if dot < 0.0 {
        b = [-b[0], -b[1], -b[2], -b[3]];
        dot = -dot;
    }

    if dot > 0.9995 {
        return quat_normalize([
            a[0] + (b[0] - a[0]) * t,
            a[1] + (b[1] - a[1]) * t,
            a[2] + (b[2] - a[2]) * t,
            a[3] + (b[3] - a[3]) * t,
        ]);
    }

    let theta = dot.clamp(-1.0, 1.0).acos();
    let sin_theta = theta.sin();
    let w0 = ((1.0 - t) * theta).sin() / sin_theta;
    let w1 = (t * theta).sin() / sin_theta;
    quat_normalize([
        a[0] * w0 + b[0] * w1,
        a[1] * w0 + b[1] * w1,
        a[2] * w0 + b[2] * w1,
        a[3] * w0 + b[3] * w1,
    ])
}

/// Build a column-major 4×4 TRS matrix `T(pos) * R(rot) * S(scale)`.
pub fn mat4_from_trs(pos: [f32; 3], rot: Quat, scale: [f32; 3]) -> Mat4 {
    let [x, y, z, w] = quat_normalize(rot);
    let xx = x * x;
    let yy = y * y;
    let zz = z * z;
    let xy = x * y;
    let xz = x * z;
    let yz = y * z;
    let wx = w * x;
    let wy = w * y;
    let wz = w * z;

    let [sx, sy, sz] = scale;
    [
        [
            (1.0 - 2.0 * (yy + zz)) * sx,
            (2.0 * (xy + wz)) * sx,
            (2.0 * (xz - wy)) * sx,
            0.0,
        ],
        [
            (2.0 * (xy - wz)) * sy,
            (1.0 - 2.0 * (xx + zz)) * sy,
            (2.0 * (yz + wx)) * sy,
            0.0,
        ],
        [
            (2.0 * (xz + wy)) * sz,
            (2.0 * (yz - wx)) * sz,
            (1.0 - 2.0 * (xx + yy)) * sz,
            0.0,
        ],
        [pos[0], pos[1], pos[2], 1.0],
    ]
}

/// Column-major 4×4 matrix multiplication `a * b`.
pub fn mat4_mul(a: Mat4, b: Mat4) -> Mat4 {
    let mut out = [[0.0_f32; 4]; 4];
    for col in 0..4 {
        for row in 0..4 {
            out[col][row] = a[0][row] * b[col][0]
                + a[1][row] * b[col][1]
                + a[2][row] * b[col][2]
                + a[3][row] * b[col][3];
        }
    }
    out
}

/// General 4×4 matrix inverse via cofactors. Returns `None` if singular.
pub fn mat4_inverse(m: Mat4) -> Option<Mat4> {
    let c00 = m[2][2] * m[3][3] - m[3][2] * m[2][3];
    let c02 = m[1][2] * m[3][3] - m[3][2] * m[1][3];
    let c03 = m[1][2] * m[2][3] - m[2][2] * m[1][3];

    let c04 = m[2][1] * m[3][3] - m[3][1] * m[2][3];
    let c06 = m[1][1] * m[3][3] - m[3][1] * m[1][3];
    let c07 = m[1][1] * m[2][3] - m[2][1] * m[1][3];

    let c08 = m[2][1] * m[3][2] - m[3][1] * m[2][2];
    let c10 = m[1][1] * m[3][2] - m[3][1] * m[1][2];
    let c11 = m[1][1] * m[2][2] - m[2][1] * m[1][2];

    let c12 = m[2][0] * m[3][3] - m[3][0] * m[2][3];
    let c14 = m[1][0] * m[3][3] - m[3][0] * m[1][3];
    let c15 = m[1][0] * m[2][3] - m[2][0] * m[1][3];

    let c16 = m[2][0] * m[3][2] - m[3][0] * m[2][2];
    let c18 = m[1][0] * m[3][2] - m[3][0] * m[1][2];
    let c19 = m[1][0] * m[2][2] - m[2][0] * m[1][2];

    let c20 = m[2][0] * m[3][1] - m[3][0] * m[2][1];
    let c22 = m[1][0] * m[3][1] - m[3][0] * m[1][1];
    let c23 = m[1][0] * m[2][1] - m[2][0] * m[1][1];

    let fac0 = [c00, c00, c02, c03];
    let fac1 = [c04, c04, c06, c07];
    let fac2 = [c08, c08, c10, c11];
    let fac3 = [c12, c12, c14, c15];
    let fac4 = [c16, c16, c18, c19];
    let fac5 = [c20, c20, c22, c23];

    let vec0 = [m[1][0], m[0][0], m[0][0], m[0][0]];
    let vec1 = [m[1][1], m[0][1], m[0][1], m[0][1]];
    let vec2 = [m[1][2], m[0][2], m[0][2], m[0][2]];
    let vec3 = [m[1][3], m[0][3], m[0][3], m[0][3]];

    let mut inv = [[0.0_f32; 4]; 4];
    let sign_a = [1.0, -1.0, 1.0, -1.0];
    let sign_b = [-1.0, 1.0, -1.0, 1.0];

    for i in 0..4 {
        inv[0][i] = (vec1[i] * fac0[i] - vec2[i] * fac1[i] + vec3[i] * fac2[i]) * sign_a[i];
        inv[1][i] = (vec0[i] * fac0[i] - vec2[i] * fac3[i] + vec3[i] * fac4[i]) * sign_b[i];
        inv[2][i] = (vec0[i] * fac1[i] - vec1[i] * fac3[i] + vec3[i] * fac5[i]) * sign_a[i];
        inv[3][i] = (vec0[i] * fac2[i] - vec1[i] * fac4[i] + vec2[i] * fac5[i]) * sign_b[i];
    }

    let det = m[0][0] * inv[0][0]
        + m[0][1] * inv[1][0]
        + m[0][2] * inv[2][0]
        + m[0][3] * inv[3][0];
    if det.abs() < 1e-12 {
        return None;
    }

    let inv_det = det.recip();
    for col in &mut inv {
        for entry in col {
            *entry *= inv_det;
        }
    }
    Some(inv)
}

/// Transform a 3D point `(x, y, z, 1)` by a column-major 4×4 matrix.
#[inline]
pub fn mat4_transform_point(m: Mat4, p: [f32; 3]) -> [f32; 3] {
    [
        m[0][0] * p[0] + m[1][0] * p[1] + m[2][0] * p[2] + m[3][0],
        m[0][1] * p[0] + m[1][1] * p[1] + m[2][1] * p[2] + m[3][1],
        m[0][2] * p[0] + m[1][2] * p[1] + m[2][2] * p[2] + m[3][2],
    ]
}

/// Transform a 3D direction vector `(x, y, z, 0)` by the upper-left 3×3 of `m`.
#[inline]
pub fn mat4_transform_vector(m: Mat4, v: [f32; 3]) -> [f32; 3] {
    [
        m[0][0] * v[0] + m[1][0] * v[1] + m[2][0] * v[2],
        m[0][1] * v[0] + m[1][1] * v[1] + m[2][1] * v[2],
        m[0][2] * v[0] + m[1][2] * v[1] + m[2][2] * v[2],
    ]
}

// ---------------------------------------------------------------------------
// Skeleton & Bone Hierarchy
// ---------------------------------------------------------------------------

/// Single joint/bone in a [`Skeleton`].
#[derive(Clone, Debug, PartialEq)]
pub struct Bone {
    pub name: String,
    pub parent: Option<usize>,
    pub rest_pos: [f32; 3],
    pub rest_rot: Quat,
    pub inv_bind_mat: Mat4,
}

/// Local-space pose for one bone during animation evaluation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BonePose {
    pub pos: [f32; 3],
    pub rot: Quat,
    pub scale: [f32; 3],
}

impl BonePose {
    #[inline]
    pub const fn new(pos: [f32; 3], rot: Quat, scale: [f32; 3]) -> Self {
        Self { pos, rot, scale }
    }

    #[inline]
    pub fn to_mat4(self) -> Mat4 {
        mat4_from_trs(self.pos, self.rot, self.scale)
    }
}

/// Hierarchical skeletal armature.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Skeleton {
    pub bones: Vec<Bone>,
}

impl Skeleton {
    pub fn new() -> Self {
        Self { bones: Vec::new() }
    }

    /// Add a bone and automatically compute its `inv_bind_mat` from the
    /// current hierarchy's rest pose.
    pub fn add_bone(
        &mut self,
        name: impl Into<String>,
        parent: Option<usize>,
        rest_pos: [f32; 3],
        rest_rot: Quat,
    ) -> usize {
        let idx = self.bones.len();
        self.bones.push(Bone {
            name: name.into(),
            parent,
            rest_pos,
            rest_rot: quat_normalize(rest_rot),
            inv_bind_mat: MAT4_IDENTITY,
        });
        let world_rest = self.evaluate_pose(&self.rest_pose());
        self.bones[idx].inv_bind_mat = mat4_inverse(world_rest[idx]).unwrap_or(MAT4_IDENTITY);
        idx
    }

    /// Recompute `inv_bind_mat` for every bone from the rest pose.
    pub fn recompute_inv_bind_matrices(&mut self) {
        let world_rest = self.evaluate_pose(&self.rest_pose());
        for (bone, &world) in self.bones.iter_mut().zip(world_rest.iter()) {
            bone.inv_bind_mat = mat4_inverse(world).unwrap_or(MAT4_IDENTITY);
        }
    }

    /// Build the local-space rest pose for all bones.
    pub fn rest_pose(&self) -> Vec<BonePose> {
        self.bones
            .iter()
            .map(|b| BonePose {
                pos: b.rest_pos,
                rot: b.rest_rot,
                scale: [1.0, 1.0, 1.0],
            })
            .collect()
    }

    /// Forward kinematics: evaluate world-space 4×4 matrices for every bone
    /// given `local_poses`. If `local_poses` has fewer entries than
    /// `self.bones`, missing bones fall back to their rest pose.
    ///
    /// Supports arbitrary bone ordering (parent index > child index) and
    /// safely breaks any cyclic parent references.
    pub fn evaluate_pose(&self, local_poses: &[BonePose]) -> Vec<Mat4> {
        let n = self.bones.len();
        let mut world = vec![MAT4_IDENTITY; n];
        let mut state = vec![0u8; n]; // 0 = unvisited, 1 = visiting, 2 = done

        fn resolve(
            idx: usize,
            bones: &[Bone],
            local_poses: &[BonePose],
            world: &mut [Mat4],
            state: &mut [u8],
        ) -> Mat4 {
            if state[idx] == 2 {
                return world[idx];
            }
            if state[idx] == 1 {
                // Cycle guard.
                return MAT4_IDENTITY;
            }
            state[idx] = 1;
            let local = if idx < local_poses.len() {
                local_poses[idx].to_mat4()
            } else {
                mat4_from_trs(bones[idx].rest_pos, bones[idx].rest_rot, [1.0, 1.0, 1.0])
            };
            let mat = match bones[idx].parent {
                Some(p) if p < bones.len() && p != idx => {
                    let parent_world = resolve(p, bones, local_poses, world, state);
                    mat4_mul(parent_world, local)
                }
                _ => local,
            };
            world[idx] = mat;
            state[idx] = 2;
            mat
        }

        for i in 0..n {
            resolve(i, &self.bones, local_poses, &mut world, &mut state);
        }
        world
    }

    /// Compute final palette of skinning matrices `world_mat[i] * inv_bind_mat[i]`.
    pub fn skinning_matrices(&self, local_poses: &[BonePose]) -> Vec<Mat4> {
        let world = self.evaluate_pose(local_poses);
        world
            .into_iter()
            .zip(self.bones.iter())
            .map(|(w, b)| mat4_mul(w, b.inv_bind_mat))
            .collect()
    }
}

// ---------------------------------------------------------------------------
// Keyframe Animation Channels (Quaternion SLERP & Linear Translation)
// ---------------------------------------------------------------------------

/// Timestamped keyframe value.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Keyframe<T> {
    pub time: f32,
    pub value: T,
}

/// Quaternion SLERP keyframe channel targeting a single bone's local rotation.
#[derive(Clone, Debug, PartialEq)]
pub struct RotationChannel {
    pub bone_index: usize,
    pub keyframes: Vec<Keyframe<Quat>>,
}

impl RotationChannel {
    /// Sample the channel at `time` (seconds) using shortest-path quaternion SLERP.
    /// Assumes `keyframes` is sorted by ascending `time`.
    pub fn sample(&self, time: f32) -> Quat {
        if self.keyframes.is_empty() {
            return QUAT_IDENTITY;
        }
        if self.keyframes.len() == 1 || time <= self.keyframes[0].time {
            return quat_normalize(self.keyframes[0].value);
        }
        let last = self.keyframes.len() - 1;
        if time >= self.keyframes[last].time {
            return quat_normalize(self.keyframes[last].value);
        }

        let hi = self.keyframes.partition_point(|k| k.time <= time);
        let lo = hi.saturating_sub(1);
        let k0 = self.keyframes[lo];
        let k1 = self.keyframes[hi];
        let span = k1.time - k0.time;
        let alpha = if span > 1e-8 {
            ((time - k0.time) / span).clamp(0.0, 1.0)
        } else {
            0.0
        };
        quat_slerp(k0.value, k1.value, alpha)
    }
}

/// Linear keyframe channel targeting a single bone's local translation.
#[derive(Clone, Debug, PartialEq)]
pub struct TranslationChannel {
    pub bone_index: usize,
    pub keyframes: Vec<Keyframe<[f32; 3]>>,
}

impl TranslationChannel {
    /// Sample the channel at `time` (seconds) with linear interpolation.
    pub fn sample(&self, time: f32) -> [f32; 3] {
        if self.keyframes.is_empty() {
            return [0.0, 0.0, 0.0];
        }
        if self.keyframes.len() == 1 || time <= self.keyframes[0].time {
            return self.keyframes[0].value;
        }
        let last = self.keyframes.len() - 1;
        if time >= self.keyframes[last].time {
            return self.keyframes[last].value;
        }

        let hi = self.keyframes.partition_point(|k| k.time <= time);
        let lo = hi.saturating_sub(1);
        let k0 = self.keyframes[lo];
        let k1 = self.keyframes[hi];
        let span = k1.time - k0.time;
        let alpha = if span > 1e-8 {
            ((time - k0.time) / span).clamp(0.0, 1.0)
        } else {
            0.0
        };
        [
            k0.value[0] + (k1.value[0] - k0.value[0]) * alpha,
            k0.value[1] + (k1.value[1] - k0.value[1]) * alpha,
            k0.value[2] + (k1.value[2] - k0.value[2]) * alpha,
        ]
    }
}

/// Collection of rotation and translation keyframe channels for a skeleton.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AnimationClip {
    pub name: String,
    pub duration: f32,
    pub rotations: Vec<RotationChannel>,
    pub translations: Vec<TranslationChannel>,
}

impl AnimationClip {
    /// Sample all channels at `time` on top of `skeleton.rest_pose()`.
    pub fn sample_pose(&self, skeleton: &Skeleton, time: f32) -> Vec<BonePose> {
        let mut poses = skeleton.rest_pose();
        for ch in &self.rotations {
            if ch.bone_index < poses.len() && !ch.keyframes.is_empty() {
                poses[ch.bone_index].rot = ch.sample(time);
            }
        }
        for ch in &self.translations {
            if ch.bone_index < poses.len() && !ch.keyframes.is_empty() {
                poses[ch.bone_index].pos = ch.sample(time);
            }
        }
        poses
    }
}

// ---------------------------------------------------------------------------
// Linear-Blend Vertex Skinning (up to 4 normalized bone weights per vertex)
// ---------------------------------------------------------------------------

/// Bind-pose vertex with up to 4 bone influences.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SkinVertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub joints: [u16; 4],
    pub weights: [f32; 4],
}

/// Linear-blend skinning (LBS) over `vertices` using `skin_matrices`.
///
/// Supports up to 4 bone weights per vertex and automatically normalizes
/// positive in-bounds weights to sum to `1.0`. Vertices with zero total valid
/// weight are passed through unchanged.
///
/// Returns `(skinned_positions, skinned_normals)`.
pub fn skin_vertices(
    vertices: &[SkinVertex],
    skin_matrices: &[Mat4],
) -> (Vec<[f32; 3]>, Vec<[f32; 3]>) {
    let mut out_pos = Vec::with_capacity(vertices.len());
    let mut out_nrm = Vec::with_capacity(vertices.len());

    for v in vertices {
        let mut valid_w = [0.0_f32; 4];
        let mut w_sum = 0.0_f32;
        for k in 0..4 {
            let j = v.joints[k] as usize;
            let w = v.weights[k];
            if j < skin_matrices.len() && w > 0.0 {
                valid_w[k] = w;
                w_sum += w;
            }
        }

        if w_sum <= 1e-8 {
            out_pos.push(v.position);
            out_nrm.push(normalize3(v.normal));
            continue;
        }

        let inv_sum = w_sum.recip();
        let mut blend = [[0.0_f32; 4]; 4];
        for k in 0..4 {
            let wk = valid_w[k] * inv_sum;
            if wk <= 0.0 {
                continue;
            }
            let m = skin_matrices[v.joints[k] as usize];
            for col in 0..4 {
                for row in 0..4 {
                    blend[col][row] += m[col][row] * wk;
                }
            }
        }

        out_pos.push(mat4_transform_point(blend, v.position));
        out_nrm.push(normalize3(mat4_transform_vector(blend, v.normal)));
    }

    (out_pos, out_nrm)
}

#[inline]
fn normalize3(v: [f32; 3]) -> [f32; 3] {
    let len_sq = v[0] * v[0] + v[1] * v[1] + v[2] * v[2];
    if len_sq > 1e-12 {
        let inv = len_sq.sqrt().recip();
        [v[0] * inv, v[1] * inv, v[2] * inv]
    } else {
        [0.0, 0.0, 1.0]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::{FRAC_PI_2, FRAC_PI_4};

    fn assert_vec3_near(a: [f32; 3], b: [f32; 3], eps: f32) {
        for i in 0..3 {
            assert!(
                (a[i] - b[i]).abs() <= eps,
                "vec3 mismatch at axis {i}: {a:?} vs {b:?}"
            );
        }
    }

    #[test]
    fn rest_pose_skinning_is_identity() {
        let mut skel = Skeleton::new();
        let root = skel.add_bone("root", None, [0.0, 1.0, 0.0], QUAT_IDENTITY);
        let mid = skel.add_bone(
            "mid",
            Some(root),
            [1.0, 0.0, 0.0],
            quat_from_axis_angle([0.0, 0.0, 1.0], FRAC_PI_4),
        );
        let tip = skel.add_bone("tip", Some(mid), [0.5, 0.25, 0.0], QUAT_IDENTITY);

        let skin_mats = skel.skinning_matrices(&skel.rest_pose());
        for (idx, m) in skin_mats.iter().enumerate() {
            for col in 0..4 {
                for row in 0..4 {
                    let expected = if col == row { 1.0 } else { 0.0 };
                    assert!(
                        (m[col][row] - expected).abs() < 1e-5,
                        "bone {idx} skin mat[{col}][{row}] = {}, expected {expected}",
                        m[col][row]
                    );
                }
            }
        }

        let verts = [SkinVertex {
            position: [1.2, 2.3, -0.4],
            normal: [0.0, 1.0, 0.0],
            joints: [root as u16, mid as u16, tip as u16, 0],
            weights: [0.2, 0.5, 0.3, 0.0],
        }];
        let (pos, nrm) = skin_vertices(&verts, &skin_mats);
        assert_vec3_near(pos[0], verts[0].position, 1e-5);
        assert_vec3_near(nrm[0], verts[0].normal, 1e-5);
    }

    #[test]
    fn forward_kinematics_hierarchical_rotation() {
        let mut skel = Skeleton::new();
        let root = skel.add_bone("root", None, [0.0, 0.0, 0.0], QUAT_IDENTITY);
        let elbow = skel.add_bone("elbow", Some(root), [1.0, 0.0, 0.0], QUAT_IDENTITY);
        let wrist = skel.add_bone("wrist", Some(elbow), [1.0, 0.0, 0.0], QUAT_IDENTITY);

        let mut pose = skel.rest_pose();
        // Rotate root +90 deg around Z -> elbow moves to (0, 1, 0).
        pose[root].rot = quat_from_axis_angle([0.0, 0.0, 1.0], FRAC_PI_2);
        // Rotate elbow another +90 deg around Z -> wrist moves to (-1, 1, 0).
        pose[elbow].rot = quat_from_axis_angle([0.0, 0.0, 1.0], FRAC_PI_2);

        let world = skel.evaluate_pose(&pose);
        let elbow_pos = mat4_transform_point(world[elbow], [0.0, 0.0, 0.0]);
        let wrist_pos = mat4_transform_point(world[wrist], [0.0, 0.0, 0.0]);
        assert_vec3_near(elbow_pos, [0.0, 1.0, 0.0], 1e-5);
        assert_vec3_near(wrist_pos, [-1.0, 1.0, 0.0], 1e-5);
    }

    #[test]
    fn quat_slerp_channel_shortest_path_and_midpoint() {
        let q0 = QUAT_IDENTITY;
        let q90 = quat_from_axis_angle([0.0, 1.0, 0.0], FRAC_PI_2);
        // Negate q90 to verify antipodal shortest-path handling.
        let q90_neg = [-q90[0], -q90[1], -q90[2], -q90[3]];

        let ch = RotationChannel {
            bone_index: 0,
            keyframes: vec![
                Keyframe { time: 0.0, value: q0 },
                Keyframe { time: 2.0, value: q90_neg },
            ],
        };

        let mid = ch.sample(1.0);
        let expected_45 = quat_from_axis_angle([0.0, 1.0, 0.0], FRAC_PI_4);
        // Compare via dot product (sign-invariant for unit quaternions).
        let dot = (mid[0] * expected_45[0]
            + mid[1] * expected_45[1]
            + mid[2] * expected_45[2]
            + mid[3] * expected_45[3])
            .abs();
        assert!((dot - 1.0).abs() < 1e-5, "SLERP midpoint dot = {dot}");

        // Out-of-range clamping.
        let before = ch.sample(-1.0);
        assert!((before[3] - 1.0).abs() < 1e-6);
        let after = ch.sample(5.0);
        let dot_end = (after[0] * q90[0]
            + after[1] * q90[1]
            + after[2] * q90[2]
            + after[3] * q90[3])
            .abs();
        assert!((dot_end - 1.0).abs() < 1e-5);
    }

    #[test]
    fn linear_blend_skinning_4_weights_normalization() {
        // 4 bones translating along +X by 0, 2, 4, 8 respectively.
        let mats = [
            mat4_from_trs([0.0, 0.0, 0.0], QUAT_IDENTITY, [1.0, 1.0, 1.0]),
            mat4_from_trs([2.0, 0.0, 0.0], QUAT_IDENTITY, [1.0, 1.0, 1.0]),
            mat4_from_trs([4.0, 0.0, 0.0], QUAT_IDENTITY, [1.0, 1.0, 1.0]),
            mat4_from_trs([8.0, 0.0, 0.0], QUAT_IDENTITY, [1.0, 1.0, 1.0]),
        ];

        // Unnormalized weights [1, 1, 1, 1] -> normalized [0.25, 0.25, 0.25, 0.25]
        // Expected X offset: 0.25 * (0 + 2 + 4 + 8) = 3.5.
        let verts = [
            SkinVertex {
                position: [1.0, 2.0, 3.0],
                normal: [0.0, 1.0, 0.0],
                joints: [0, 1, 2, 3],
                weights: [1.0, 1.0, 1.0, 1.0],
            },
            // Zero-weight vertex passes through unchanged.
            SkinVertex {
                position: [-5.0, 0.5, 1.0],
                normal: [0.0, 0.0, 2.0],
                joints: [0, 0, 0, 0],
                weights: [0.0, 0.0, 0.0, 0.0],
            },
        ];

        let (pos, nrm) = skin_vertices(&verts, &mats);
        assert_vec3_near(pos[0], [4.5, 2.0, 3.0], 1e-5);
        assert_vec3_near(nrm[0], [0.0, 1.0, 0.0], 1e-5);
        assert_vec3_near(pos[1], [-5.0, 0.5, 1.0], 1e-5);
        assert_vec3_near(nrm[1], [0.0, 0.0, 1.0], 1e-5);
    }
}
