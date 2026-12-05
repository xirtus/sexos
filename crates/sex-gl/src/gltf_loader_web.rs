// SPDX-License-Identifier: GPL-3.0-only
//! Zero-dependency glTF 2.0 `.glb` binary container parser & scene builder
//! (`#![no_std]` + `alloc`).
//!
//! Parses binary glTF 2.0 (`.glb`) assets directly in pure Rust with strict
//! bounds checking and zero external JSON/glTF dependencies:
//! - Validates the 12-byte `glTF` v2 header (`magic`, `version == 2`, total
//!   declared `length`) and `JSON` / `BIN` chunk headers with overflow-safe
//!   bounds checks.
//! - Extracts mesh primitives (`POSITION`, `NORMAL`, `TEXCOORD_0`, `indices`
//!   supporting `UNSIGNED_BYTE`, `UNSIGNED_SHORT`, and `UNSIGNED_INT`).
//! - Extracts PBR metallic-roughness materials ([`GltfPbrMaterial`]) and maps
//!   them directly to [`ThreeMaterial::Standard`] ([`MeshStandardMaterial`]).
//! - Reconstructs the node TRS hierarchy ([`GltfNode`]), world transforms,
//!   skinning joints + inverse bind matrices ([`GltfSkin`]), and keyframe
//!   animation channels ([`GltfAnimChannel`]) with linear / step / slerp
//!   evaluation.
//! - Produces [`ThreeJsMesh`]-ready renderables for
//!   [`crate::canvas_gl_bridge::Canvas3dContext::render_threejs_pass`].

use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::fmt;

use crate::canvas_gl_bridge::{ThreeJsMesh, ThreeJsVertex};
use crate::threejs_materials::{
    clamp01, cross3, mat4_identity, mat4_mul, normalize3, sub3, MeshStandardMaterial, ThreeMaterial,
};
use crate::webxr_stereo::{quat_normalize, quat_slerp};

// ============================================================================
// 1. GLB Container Constants & Error Types
// ============================================================================

/// Little-endian ASCII `"glTF"` (`0x46546C67`).
pub const GLB_MAGIC: u32 = 0x4654_6C67;

/// Supported glTF binary container version (`2`).
pub const GLB_VERSION: u32 = 2;

/// Little-endian ASCII `"JSON"` (`0x4E4F534A`).
pub const CHUNK_TYPE_JSON: u32 = 0x4E4F_534A;

/// Little-endian ASCII `"BIN\0"` (`0x004E4942`).
pub const CHUNK_TYPE_BIN: u32 = 0x004E_4942;

/// Size of the fixed GLB header in bytes.
pub const GLB_HEADER_LEN: usize = 12;

/// Size of each GLB chunk header (`chunkLength` + `chunkType`) in bytes.
pub const GLB_CHUNK_HEADER_LEN: usize = 8;

/// Maximum JSON nesting depth permitted during parsing.
const MAX_JSON_DEPTH: usize = 64;

/// glTF component type constants (WebGL / glTF 2.0 spec).
const COMP_I8: u32 = 5120;
const COMP_U8: u32 = 5121;
const COMP_I16: u32 = 5122;
const COMP_U16: u32 = 5123;
const COMP_U32: u32 = 5125;
const COMP_F32: u32 = 5126;

/// Error returned by [`parse_glb`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GltfError {
    /// Input buffer is shorter than the 12-byte GLB header.
    TooShort,
    /// First 4 bytes do not match [`GLB_MAGIC`] (`"glTF"`).
    InvalidMagic(u32),
    /// GLB version field is not `2`.
    UnsupportedVersion(u32),
    /// Declared total length in header is `< 12` or exceeds actual slice length.
    DeclaredLengthMismatch { declared: usize, actual: usize },
    /// A chunk header or chunk payload extends past the declared container length.
    TruncatedChunk,
    /// First chunk is absent or does not have type [`CHUNK_TYPE_JSON`].
    MissingJsonChunk,
    /// JSON chunk is not valid UTF-8.
    InvalidJsonUtf8,
    /// JSON payload failed syntax or schema validation.
    JsonSyntaxError(&'static str),
    /// JSON nesting exceeded [`MAX_JSON_DEPTH`].
    TooDeepNesting,
    /// An accessor required a `BIN` chunk that is missing.
    MissingBinChunk,
    /// A `bufferView` index or byte range is out of bounds of the `BIN` chunk.
    BufferViewOutOfBounds { index: usize },
    /// An `accessor` index or element slice is out of bounds of its `bufferView`.
    AccessorOutOfBounds { index: usize },
    /// Unsupported glTF `componentType`.
    UnsupportedComponentType(u32),
    /// Accessor `type` does not match the attribute being decoded.
    UnsupportedAccessorType,
    /// Node hierarchy contains an out-of-range child index or cycle.
    InvalidHierarchy,
}

impl fmt::Display for GltfError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self)
    }
}

// ============================================================================
// 2. Public Scene, Material, Mesh, Node, Skin & Animation Types
// ============================================================================

/// glTF 2.0 material alpha rendering mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GltfAlphaMode {
    #[default]
    Opaque,
    Mask,
    Blend,
}

/// PBR metallic-roughness material extracted from a glTF 2.0 `material` entry.
#[derive(Clone, Debug, PartialEq)]
pub struct GltfPbrMaterial {
    pub name: String,
    /// Linear RGBA base color factor (default `[1, 1, 1, 1]`).
    pub base_color_factor: [f32; 4],
    /// Metallic factor in `[0, 1]` (glTF 2.0 default `1.0`).
    pub metallic_factor: f32,
    /// Roughness factor in `[0, 1]` (glTF 2.0 default `1.0`).
    pub roughness_factor: f32,
    /// Linear RGB emissive factor (default `[0, 0, 0]`).
    pub emissive_factor: [f32; 3],
    pub alpha_mode: GltfAlphaMode,
    /// Alpha cutoff threshold used when `alpha_mode == GltfAlphaMode::Mask`.
    pub alpha_cutoff: f32,
    pub double_sided: bool,
}

impl Default for GltfPbrMaterial {
    fn default() -> Self {
        Self {
            name: String::new(),
            base_color_factor: [1.0, 1.0, 1.0, 1.0],
            metallic_factor: 1.0,
            roughness_factor: 1.0,
            emissive_factor: [0.0, 0.0, 0.0],
            alpha_mode: GltfAlphaMode::Opaque,
            alpha_cutoff: 0.5,
            double_sided: false,
        }
    }
}

impl GltfPbrMaterial {
    /// Converts this glTF 2.0 PBR material into a Three.js [`MeshStandardMaterial`]
    /// wrapped in [`ThreeMaterial::Standard`].
    pub fn to_three_material(&self) -> ThreeMaterial {
        let opacity = match self.alpha_mode {
            GltfAlphaMode::Opaque => 1.0,
            GltfAlphaMode::Mask | GltfAlphaMode::Blend => clamp01(self.base_color_factor[3]),
        };
        let alpha_test = match self.alpha_mode {
            GltfAlphaMode::Mask => clamp01(self.alpha_cutoff),
            GltfAlphaMode::Opaque | GltfAlphaMode::Blend => 0.0,
        };
        ThreeMaterial::Standard(MeshStandardMaterial {
            color: [
                self.base_color_factor[0].max(0.0),
                self.base_color_factor[1].max(0.0),
                self.base_color_factor[2].max(0.0),
            ],
            roughness: clamp01(self.roughness_factor),
            metalness: clamp01(self.metallic_factor),
            emissive: [
                self.emissive_factor[0].max(0.0),
                self.emissive_factor[1].max(0.0),
                self.emissive_factor[2].max(0.0),
            ],
            emissive_intensity: 1.0,
            env_map_intensity: 1.0,
            opacity,
            alpha_test,
            ao_map_intensity: 1.0,
            receive_shadow: true,
            tone_mapped: true,
        })
    }
}

/// Single renderable triangle primitive within a [`GltfMesh`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GltfPrimitive {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub uvs: Vec<[f32; 2]>,
    pub indices: Vec<u32>,
    pub material_index: Option<usize>,
}

impl GltfPrimitive {
    /// Builds [`ThreeJsVertex`] array ready for [`crate::canvas_gl_bridge::Canvas3dContext`].
    pub fn to_threejs_vertices(&self) -> Vec<ThreeJsVertex> {
        let mut verts = Vec::with_capacity(self.positions.len());
        for (i, &pos) in self.positions.iter().enumerate() {
            let norm = self.normals.get(i).copied().unwrap_or([0.0, 1.0, 0.0]);
            verts.push(ThreeJsVertex::new(pos, norm));
        }
        verts
    }

    /// Groups flat triangle indices into `[u32; 3]` tuples.
    pub fn triangle_indices(&self) -> Vec<[u32; 3]> {
        let mut tris = Vec::with_capacity(self.indices.len() / 3);
        for chunk in self.indices.chunks_exact(3) {
            tris.push([chunk[0], chunk[1], chunk[2]]);
        }
        tris
    }
}

/// Mesh containing one or more geometry primitives.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GltfMesh {
    pub name: String,
    pub primitives: Vec<GltfPrimitive>,
}

/// Scene graph node with TRS transform, optional raw matrix, mesh, and skin.
#[derive(Clone, Debug, PartialEq)]
pub struct GltfNode {
    pub name: String,
    pub children: Vec<usize>,
    pub parent: Option<usize>,
    pub mesh: Option<usize>,
    pub skin: Option<usize>,
    pub translation: [f32; 3],
    /// Unit quaternion `[x, y, z, w]`.
    pub rotation: [f32; 4],
    pub scale: [f32; 3],
    /// Optional explicit column-major 4x4 local matrix from glTF `node.matrix`.
    pub matrix: Option<[[f32; 4]; 4]>,
}

impl Default for GltfNode {
    fn default() -> Self {
        Self {
            name: String::new(),
            children: Vec::new(),
            parent: None,
            mesh: None,
            skin: None,
            translation: [0.0, 0.0, 0.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0, 1.0, 1.0],
            matrix: None,
        }
    }
}

impl GltfNode {
    /// Returns the node's column-major local transform matrix (`T * R * S` unless
    /// an explicit `matrix` was supplied).
    pub fn local_matrix(&self) -> [[f32; 4]; 4] {
        if let Some(m) = self.matrix {
            return m;
        }
        trs_to_mat4(self.translation, self.rotation, self.scale)
    }
}

/// Skeletal skinning binding (`joints` + `inverseBindMatrices`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GltfSkin {
    pub name: String,
    pub skeleton: Option<usize>,
    pub joints: Vec<usize>,
    pub inverse_bind_matrices: Vec<[[f32; 4]; 4]>,
}

/// Animated node property path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GltfAnimPath {
    Translation,
    Rotation,
    Scale,
    Weights,
}

/// Keyframe interpolation mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GltfInterpolation {
    #[default]
    Linear,
    Step,
    CubicSpline,
}

/// Single keyframe animation channel targeting a [`GltfNode`] property.
#[derive(Clone, Debug, PartialEq)]
pub struct GltfAnimChannel {
    pub animation_name: String,
    pub target_node: usize,
    pub path: GltfAnimPath,
    pub interpolation: GltfInterpolation,
    /// Keyframe timestamps in seconds (monotonically increasing).
    pub times: Vec<f32>,
    /// Flattened keyframe values (3 floats per keyframe for Translation/Scale,
    /// 4 floats per keyframe for Rotation; 3x stride for CubicSpline).
    pub values: Vec<f32>,
}

impl GltfAnimChannel {
    /// Evaluates a `VEC3` channel (`Translation` or `Scale`) at `time` seconds.
    pub fn sample_vec3(&self, time: f32) -> Option<[f32; 3]> {
        let n = self.times.len();
        if n == 0 {
            return None;
        }
        let stride = match self.interpolation {
            GltfInterpolation::CubicSpline => 9,
            _ => 3,
        };
        let val_offset = match self.interpolation {
            GltfInterpolation::CubicSpline => 3,
            _ => 0,
        };
        if self.values.len() < n * stride {
            return None;
        }
        let read_v = |idx: usize| -> [f32; 3] {
            let base = idx * stride + val_offset;
            [self.values[base], self.values[base + 1], self.values[base + 2]]
        };
        if n == 1 || time <= self.times[0] {
            return Some(read_v(0));
        }
        if time >= self.times[n - 1] {
            return Some(read_v(n - 1));
        }
        let seg = find_keyframe_segment(&self.times, time);
        let a = read_v(seg);
        if self.interpolation == GltfInterpolation::Step {
            return Some(a);
        }
        let b = read_v(seg + 1);
        let dt = self.times[seg + 1] - self.times[seg];
        let t = if dt > 1e-8 {
            clamp01((time - self.times[seg]) / dt)
        } else {
            0.0
        };
        Some([
            a[0] + (b[0] - a[0]) * t,
            a[1] + (b[1] - a[1]) * t,
            a[2] + (b[2] - a[2]) * t,
        ])
    }

    /// Evaluates a `VEC4` quaternion `Rotation` channel at `time` seconds using
    /// normalized slerp (or step).
    pub fn sample_quat(&self, time: f32) -> Option<[f32; 4]> {
        let n = self.times.len();
        if n == 0 {
            return None;
        }
        let stride = match self.interpolation {
            GltfInterpolation::CubicSpline => 12,
            _ => 4,
        };
        let val_offset = match self.interpolation {
            GltfInterpolation::CubicSpline => 4,
            _ => 0,
        };
        if self.values.len() < n * stride {
            return None;
        }
        let read_q = |idx: usize| -> [f32; 4] {
            let base = idx * stride + val_offset;
            quat_normalize([
                self.values[base],
                self.values[base + 1],
                self.values[base + 2],
                self.values[base + 3],
            ])
        };
        if n == 1 || time <= self.times[0] {
            return Some(read_q(0));
        }
        if time >= self.times[n - 1] {
            return Some(read_q(n - 1));
        }
        let seg = find_keyframe_segment(&self.times, time);
        let a = read_q(seg);
        if self.interpolation == GltfInterpolation::Step {
            return Some(a);
        }
        let b = read_q(seg + 1);
        let dt = self.times[seg + 1] - self.times[seg];
        let t = if dt > 1e-8 {
            clamp01((time - self.times[seg]) / dt)
        } else {
            0.0
        };
        Some(quat_slerp(a, b, t))
    }
}

/// Owned `ThreeJsMesh`-ready renderable built from a [`GltfWebScene`] node/primitive.
#[derive(Clone, Debug)]
pub struct GltfThreeJsRenderable {
    pub node_index: usize,
    pub mesh_index: usize,
    pub primitive_index: usize,
    pub vertices: Vec<ThreeJsVertex>,
    pub indices: Vec<[u32; 3]>,
    pub model_matrix: [[f32; 4]; 4],
    pub material: ThreeMaterial,
}

impl GltfThreeJsRenderable {
    /// Borrows this renderable as a [`ThreeJsMesh`] ready for
    /// [`crate::canvas_gl_bridge::Canvas3dContext::render_threejs_pass`].
    pub fn as_threejs_mesh(&self) -> ThreeJsMesh<'_> {
        ThreeJsMesh {
            vertices: &self.vertices,
            indices: &self.indices,
            model_matrix: self.model_matrix,
            material: self.material,
            cast_shadow: true,
            env_radiance: None,
        }
    }
}

/// Complete parsed glTF 2.0 Web scene.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GltfWebScene {
    pub asset_version: String,
    pub generator: Option<String>,
    pub root_nodes: Vec<usize>,
    pub nodes: Vec<GltfNode>,
    pub meshes: Vec<GltfMesh>,
    pub materials: Vec<GltfPbrMaterial>,
    pub skins: Vec<GltfSkin>,
    pub anim_channels: Vec<GltfAnimChannel>,
}

impl GltfWebScene {
    /// Computes column-major world-space 4x4 matrices for every node in the scene
    /// by traversing from `root_nodes` down the parent-child hierarchy.
    pub fn compute_world_matrices(&self) -> Vec<[[f32; 4]; 4]> {
        let mut world = vec![mat4_identity(); self.nodes.len()];
        let mut visited = vec![false; self.nodes.len()];
        let mut stack: Vec<(usize, [[f32; 4]; 4])> = Vec::new();

        for &root in &self.root_nodes {
            if root < self.nodes.len() {
                stack.push((root, mat4_identity()));
            }
        }
        // Also cover any orphan root nodes not explicitly listed in `scenes[0].nodes`.
        for (idx, node) in self.nodes.iter().enumerate() {
            if node.parent.is_none() && !self.root_nodes.contains(&idx) {
                stack.push((idx, mat4_identity()));
            }
        }

        while let Some((idx, parent_mat)) = stack.pop() {
            if idx >= self.nodes.len() || visited[idx] {
                continue;
            }
            visited[idx] = true;
            let local = self.nodes[idx].local_matrix();
            let w = mat4_mul(&parent_mat, &local);
            world[idx] = w;
            for &child in &self.nodes[idx].children {
                if child < self.nodes.len() && !visited[child] {
                    stack.push((child, w));
                }
            }
        }
        world
    }

    /// Evaluates all [`GltfAnimChannel`]s at `time` seconds and applies the
    /// resulting TRS updates to target nodes.
    pub fn apply_animation(&mut self, time: f32) {
        for ch in &self.anim_channels {
            if ch.target_node >= self.nodes.len() {
                continue;
            }
            match ch.path {
                GltfAnimPath::Translation => {
                    if let Some(t) = ch.sample_vec3(time) {
                        self.nodes[ch.target_node].translation = t;
                        self.nodes[ch.target_node].matrix = None;
                    }
                }
                GltfAnimPath::Rotation => {
                    if let Some(q) = ch.sample_quat(time) {
                        self.nodes[ch.target_node].rotation = q;
                        self.nodes[ch.target_node].matrix = None;
                    }
                }
                GltfAnimPath::Scale => {
                    if let Some(s) = ch.sample_vec3(time) {
                        self.nodes[ch.target_node].scale = s;
                        self.nodes[ch.target_node].matrix = None;
                    }
                }
                GltfAnimPath::Weights => {}
            }
        }
    }

    /// Flattens all visible mesh-bearing nodes into [`GltfThreeJsRenderable`]s
    /// with world matrices and converted [`ThreeMaterial`]s.
    pub fn build_threejs_renderables(&self) -> Vec<GltfThreeJsRenderable> {
        let world_mats = self.compute_world_matrices();
        let default_mat = GltfPbrMaterial::default().to_three_material();
        let mut out = Vec::new();

        for (node_idx, node) in self.nodes.iter().enumerate() {
            let Some(mesh_idx) = node.mesh else {
                continue;
            };
            let Some(mesh) = self.meshes.get(mesh_idx) else {
                continue;
            };
            let model_matrix = world_mats[node_idx];
            for (prim_idx, prim) in mesh.primitives.iter().enumerate() {
                let material = prim
                    .material_index
                    .and_then(|mi| self.materials.get(mi))
                    .map(GltfPbrMaterial::to_three_material)
                    .unwrap_or(default_mat);
                out.push(GltfThreeJsRenderable {
                    node_index: node_idx,
                    mesh_index: mesh_idx,
                    primitive_index: prim_idx,
                    vertices: prim.to_threejs_vertices(),
                    indices: prim.triangle_indices(),
                    model_matrix,
                    material,
                });
            }
        }
        out
    }
}

// ============================================================================
// 3. TRS Math & Keyframe Helpers
// ============================================================================

fn find_keyframe_segment(times: &[f32], time: f32) -> usize {
    let mut lo = 0usize;
    let mut hi = times.len() - 1;
    while lo + 1 < hi {
        let mid = lo + (hi - lo) / 2;
        if times[mid] <= time {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    lo
}

/// Converts glTF TRS (`translation`, unit quaternion `[x, y, z, w]`, `scale`)
/// into a column-major 4x4 matrix `T * R * S`.
pub fn trs_to_mat4(t: [f32; 3], q_raw: [f32; 4], s: [f32; 3]) -> [[f32; 4]; 4] {
    let q = quat_normalize(q_raw);
    let (x, y, z, w) = (q[0], q[1], q[2], q[3]);
    let xx = x * x;
    let yy = y * y;
    let zz = z * z;
    let xy = x * y;
    let xz = x * z;
    let yz = y * z;
    let wx = w * x;
    let wy = w * y;
    let wz = w * z;

    let c0 = [
        (1.0 - 2.0 * (yy + zz)) * s[0],
        (2.0 * (xy + wz)) * s[0],
        (2.0 * (xz - wy)) * s[0],
        0.0,
    ];
    let c1 = [
        (2.0 * (xy - wz)) * s[1],
        (1.0 - 2.0 * (xx + zz)) * s[1],
        (2.0 * (yz + wx)) * s[1],
        0.0,
    ];
    let c2 = [
        (2.0 * (xz + wy)) * s[2],
        (2.0 * (yz - wx)) * s[2],
        (1.0 - 2.0 * (xx + yy)) * s[2],
        0.0,
    ];
    let c3 = [t[0], t[1], t[2], 1.0];
    [c0, c1, c2, c3]
}

fn compute_flat_normals(positions: &[[f32; 3]], indices: &[u32]) -> Vec<[f32; 3]> {
    let mut normals = vec![[0.0f32; 3]; positions.len()];
    for tri in indices.chunks_exact(3) {
        let (i0, i1, i2) = (tri[0] as usize, tri[1] as usize, tri[2] as usize);
        if i0 < positions.len() && i1 < positions.len() && i2 < positions.len() {
            let e1 = sub3(positions[i1], positions[i0]);
            let e2 = sub3(positions[i2], positions[i0]);
            let n = cross3(e1, e2);
            for &idx in &[i0, i1, i2] {
                normals[idx][0] += n[0];
                normals[idx][1] += n[1];
                normals[idx][2] += n[2];
            }
        }
    }
    for n in &mut normals {
        let norm = normalize3(*n);
        *n = if norm == [0.0, 0.0, 0.0] {
            [0.0, 1.0, 0.0]
        } else {
            norm
        };
    }
    normals
}

// ============================================================================
// 4. Zero-Dependency `#![no_std]` JSON Parser
// ============================================================================

#[derive(Clone, Debug)]
enum JsonValue {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<JsonValue>),
    Object(Vec<(String, JsonValue)>),
}

impl JsonValue {
    fn get(&self, key: &str) -> Option<&JsonValue> {
        if let JsonValue::Object(entries) = self {
            for (k, v) in entries {
                if k == key {
                    return Some(v);
                }
            }
        }
        None
    }

    fn as_array(&self) -> Option<&[JsonValue]> {
        match self {
            JsonValue::Array(a) => Some(a),
            _ => None,
        }
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            JsonValue::String(s) => Some(s.as_str()),
            _ => None,
        }
    }

    fn as_f64(&self) -> Option<f64> {
        match self {
            JsonValue::Number(n) => Some(*n),
            _ => None,
        }
    }

    fn as_f32(&self) -> Option<f32> {
        self.as_f64().map(|n| n as f32)
    }

    fn as_u32(&self) -> Option<u32> {
        self.as_f64().and_then(|n| {
            if n.is_finite() && n >= 0.0 && n <= u32::MAX as f64 {
                Some(n as u32)
            } else {
                None
            }
        })
    }

    fn as_usize(&self) -> Option<usize> {
        self.as_f64().and_then(|n| {
            if n.is_finite() && n >= 0.0 && n <= usize::MAX as f64 {
                Some(n as usize)
            } else {
                None
            }
        })
    }

    fn as_bool(&self) -> Option<bool> {
        match self {
            JsonValue::Bool(b) => Some(*b),
            _ => None,
        }
    }
}

struct JsonParser<'a> {
    src: &'a [u8],
    pos: usize,
    depth: usize,
}

impl<'a> JsonParser<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            src: input.as_bytes(),
            pos: 0,
            depth: 0,
        }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.src.len() {
            match self.src[self.pos] {
                b' ' | b'\t' | b'\r' | b'\n' => self.pos += 1,
                _ => break,
            }
        }
    }

    fn peek(&self) -> Option<u8> {
        self.src.get(self.pos).copied()
    }

    fn parse_root(&mut self) -> Result<JsonValue, GltfError> {
        self.skip_ws();
        let val = self.parse_value()?;
        self.skip_ws();
        if self.pos != self.src.len() {
            return Err(GltfError::JsonSyntaxError("trailing characters"));
        }
        Ok(val)
    }

    fn parse_value(&mut self) -> Result<JsonValue, GltfError> {
        self.skip_ws();
        let b = self
            .peek()
            .ok_or(GltfError::JsonSyntaxError("unexpected EOF"))?;
        match b {
            b'{' => self.parse_object(),
            b'[' => self.parse_array(),
            b'"' => self.parse_string().map(JsonValue::String),
            b't' => self.parse_literal(b"true", JsonValue::Bool(true)),
            b'f' => self.parse_literal(b"false", JsonValue::Bool(false)),
            b'n' => self.parse_literal(b"null", JsonValue::Null),
            b'-' | b'0'..=b'9' => self.parse_number(),
            _ => Err(GltfError::JsonSyntaxError("unexpected token")),
        }
    }

    fn parse_literal(&mut self, lit: &[u8], val: JsonValue) -> Result<JsonValue, GltfError> {
        if self.src.get(self.pos..self.pos + lit.len()) == Some(lit) {
            self.pos += lit.len();
            Ok(val)
        } else {
            Err(GltfError::JsonSyntaxError("invalid literal"))
        }
    }

    fn parse_object(&mut self) -> Result<JsonValue, GltfError> {
        self.depth += 1;
        if self.depth > MAX_JSON_DEPTH {
            return Err(GltfError::TooDeepNesting);
        }
        self.pos += 1; // '{'
        self.skip_ws();
        let mut entries = Vec::new();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            self.depth -= 1;
            return Ok(JsonValue::Object(entries));
        }
        loop {
            self.skip_ws();
            if self.peek() != Some(b'"') {
                return Err(GltfError::JsonSyntaxError("expected object key"));
            }
            let key = self.parse_string()?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return Err(GltfError::JsonSyntaxError("expected ':'"));
            }
            self.pos += 1;
            let val = self.parse_value()?;
            entries.push((key, val));
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    self.depth -= 1;
                    return Ok(JsonValue::Object(entries));
                }
                _ => return Err(GltfError::JsonSyntaxError("expected ',' or '}'")),
            }
        }
    }

    fn parse_array(&mut self) -> Result<JsonValue, GltfError> {
        self.depth += 1;
        if self.depth > MAX_JSON_DEPTH {
            return Err(GltfError::TooDeepNesting);
        }
        self.pos += 1; // '['
        self.skip_ws();
        let mut items = Vec::new();
        if self.peek() == Some(b']') {
            self.pos += 1;
            self.depth -= 1;
            return Ok(JsonValue::Array(items));
        }
        loop {
            let val = self.parse_value()?;
            items.push(val);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    self.depth -= 1;
                    return Ok(JsonValue::Array(items));
                }
                _ => return Err(GltfError::JsonSyntaxError("expected ',' or ']'")),
            }
        }
    }

    fn parse_string(&mut self) -> Result<String, GltfError> {
        self.pos += 1; // '"'
        let mut out = String::new();
        while self.pos < self.src.len() {
            let b = self.src[self.pos];
            self.pos += 1;
            match b {
                b'"' => return Ok(out),
                b'\\' => {
                    if self.pos >= self.src.len() {
                        return Err(GltfError::JsonSyntaxError("unterminated escape"));
                    }
                    let esc = self.src[self.pos];
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000C}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            if self.pos + 4 > self.src.len() {
                                return Err(GltfError::JsonSyntaxError("truncated unicode escape"));
                            }
                            let hex = core::str::from_utf8(&self.src[self.pos..self.pos + 4])
                                .map_err(|_| GltfError::JsonSyntaxError("bad unicode escape"))?;
                            let code = u32::from_str_radix(hex, 16)
                                .map_err(|_| GltfError::JsonSyntaxError("bad unicode hex"))?;
                            self.pos += 4;
                            if let Some(ch) = char::from_u32(code) {
                                out.push(ch);
                            } else {
                                out.push('\u{FFFD}');
                            }
                        }
                        _ => return Err(GltfError::JsonSyntaxError("unknown escape")),
                    }
                }
                0x00..=0x1F => return Err(GltfError::JsonSyntaxError("unescaped control char")),
                _ if b < 0x80 => out.push(b as char),
                _ => {
                    // Multi-byte UTF-8 sequence (input is already validated UTF-8).
                    let start = self.pos - 1;
                    while self.pos < self.src.len() && (self.src[self.pos] & 0xC0) == 0x80 {
                        self.pos += 1;
                    }
                    let s = core::str::from_utf8(&self.src[start..self.pos])
                        .map_err(|_| GltfError::InvalidJsonUtf8)?;
                    out.push_str(s);
                }
            }
        }
        Err(GltfError::JsonSyntaxError("unterminated string"))
    }

    fn parse_number(&mut self) -> Result<JsonValue, GltfError> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        let digit_start = self.pos;
        while let Some(b'0'..=b'9') = self.peek() {
            self.pos += 1;
        }
        if self.pos == digit_start {
            return Err(GltfError::JsonSyntaxError("expected digit"));
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            let frac_start = self.pos;
            while let Some(b'0'..=b'9') = self.peek() {
                self.pos += 1;
            }
            if self.pos == frac_start {
                return Err(GltfError::JsonSyntaxError("expected fraction digit"));
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            let exp_start = self.pos;
            while let Some(b'0'..=b'9') = self.peek() {
                self.pos += 1;
            }
            if self.pos == exp_start {
                return Err(GltfError::JsonSyntaxError("expected exponent digit"));
            }
        }
        let s = core::str::from_utf8(&self.src[start..self.pos])
            .map_err(|_| GltfError::JsonSyntaxError("bad number"))?;
        let num = s
            .parse::<f64>()
            .map_err(|_| GltfError::JsonSyntaxError("invalid float"))?;
        if !num.is_finite() {
            return Err(GltfError::JsonSyntaxError("non-finite number"));
        }
        Ok(JsonValue::Number(num))
    }
}

// ============================================================================
// 5. BufferView & Accessor Binary Decoding
// ============================================================================

#[derive(Clone, Copy, Debug)]
struct BufferViewDesc {
    byte_offset: usize,
    byte_length: usize,
    byte_stride: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AccessorType {
    Scalar,
    Vec2,
    Vec3,
    Vec4,
    Mat4,
}

impl AccessorType {
    fn from_str(s: &str) -> Result<Self, GltfError> {
        match s {
            "SCALAR" => Ok(Self::Scalar),
            "VEC2" => Ok(Self::Vec2),
            "VEC3" => Ok(Self::Vec3),
            "VEC4" => Ok(Self::Vec4),
            "MAT4" => Ok(Self::Mat4),
            _ => Err(GltfError::UnsupportedAccessorType),
        }
    }

    const fn num_components(self) -> usize {
        match self {
            Self::Scalar => 1,
            Self::Vec2 => 2,
            Self::Vec3 => 3,
            Self::Vec4 => 4,
            Self::Mat4 => 16,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct AccessorDesc {
    buffer_view: Option<usize>,
    byte_offset: usize,
    component_type: u32,
    count: usize,
    ty: AccessorType,
    normalized: bool,
}

fn component_byte_size(component_type: u32) -> Result<usize, GltfError> {
    match component_type {
        COMP_I8 | COMP_U8 => Ok(1),
        COMP_I16 | COMP_U16 => Ok(2),
        COMP_U32 | COMP_F32 => Ok(4),
        other => Err(GltfError::UnsupportedComponentType(other)),
    }
}

fn read_le_u32(bytes: &[u8], off: usize) -> Option<u32> {
    let slice = bytes.get(off..off.checked_add(4)?)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_le_f32(bytes: &[u8], off: usize) -> f32 {
    f32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]])
}

fn read_component_as_f32(bytes: &[u8], off: usize, comp: u32, normalized: bool) -> f32 {
    match comp {
        COMP_F32 => read_le_f32(bytes, off),
        COMP_U8 => {
            let v = bytes[off] as f32;
            if normalized { v / 255.0 } else { v }
        }
        COMP_I8 => {
            let v = (bytes[off] as i8) as f32;
            if normalized { (v / 127.0).max(-1.0) } else { v }
        }
        COMP_U16 => {
            let v = u16::from_le_bytes([bytes[off], bytes[off + 1]]) as f32;
            if normalized { v / 65535.0 } else { v }
        }
        COMP_I16 => {
            let v = i16::from_le_bytes([bytes[off], bytes[off + 1]]) as f32;
            if normalized { (v / 32767.0).max(-1.0) } else { v }
        }
        COMP_U32 => u32::from_le_bytes([
            bytes[off],
            bytes[off + 1],
            bytes[off + 2],
            bytes[off + 3],
        ]) as f32,
        _ => 0.0,
    }
}

struct BinaryContext<'a> {
    bin: Option<&'a [u8]>,
    buffer_views: Vec<BufferViewDesc>,
    accessors: Vec<AccessorDesc>,
}

impl<'a> BinaryContext<'a> {
    fn resolve_accessor_slice(
        &self,
        acc_idx: usize,
        expected_ty: AccessorType,
    ) -> Result<(&'a [u8], usize, usize, AccessorDesc), GltfError> {
        let acc = *self
            .accessors
            .get(acc_idx)
            .ok_or(GltfError::AccessorOutOfBounds { index: acc_idx })?;
        if acc.ty != expected_ty {
            return Err(GltfError::UnsupportedAccessorType);
        }
        let comp_size = component_byte_size(acc.component_type)?;
        let elem_size = comp_size
            .checked_mul(acc.ty.num_components())
            .ok_or(GltfError::AccessorOutOfBounds { index: acc_idx })?;

        let bv_idx = acc
            .buffer_view
            .ok_or(GltfError::AccessorOutOfBounds { index: acc_idx })?;
        let bv = *self
            .buffer_views
            .get(bv_idx)
            .ok_or(GltfError::BufferViewOutOfBounds { index: bv_idx })?;
        let bin = self.bin.ok_or(GltfError::MissingBinChunk)?;

        let bv_end = bv
            .byte_offset
            .checked_add(bv.byte_length)
            .ok_or(GltfError::BufferViewOutOfBounds { index: bv_idx })?;
        if bv_end > bin.len() {
            return Err(GltfError::BufferViewOutOfBounds { index: bv_idx });
        }

        let stride = bv.byte_stride.unwrap_or(elem_size);
        if stride < elem_size {
            return Err(GltfError::BufferViewOutOfBounds { index: bv_idx });
        }

        if acc.count > 0 {
            let last_elem_off = (acc.count - 1)
                .checked_mul(stride)
                .and_then(|o| o.checked_add(acc.byte_offset))
                .and_then(|o| o.checked_add(elem_size))
                .ok_or(GltfError::AccessorOutOfBounds { index: acc_idx })?;
            if last_elem_off > bv.byte_length {
                return Err(GltfError::AccessorOutOfBounds { index: acc_idx });
            }
        }

        let view_slice = &bin[bv.byte_offset..bv_end];
        Ok((view_slice, acc.byte_offset, stride, acc))
    }

    fn read_scalar_f32(&self, acc_idx: usize) -> Result<Vec<f32>, GltfError> {
        let (slice, base_off, stride, acc) =
            self.resolve_accessor_slice(acc_idx, AccessorType::Scalar)?;
        let mut out = Vec::with_capacity(acc.count);
        for i in 0..acc.count {
            let off = base_off + i * stride;
            out.push(read_component_as_f32(
                slice,
                off,
                acc.component_type,
                acc.normalized,
            ));
        }
        Ok(out)
    }

    fn read_vec2_f32(&self, acc_idx: usize) -> Result<Vec<[f32; 2]>, GltfError> {
        let (slice, base_off, stride, acc) =
            self.resolve_accessor_slice(acc_idx, AccessorType::Vec2)?;
        let cs = component_byte_size(acc.component_type)?;
        let mut out = Vec::with_capacity(acc.count);
        for i in 0..acc.count {
            let off = base_off + i * stride;
            out.push([
                read_component_as_f32(slice, off, acc.component_type, acc.normalized),
                read_component_as_f32(slice, off + cs, acc.component_type, acc.normalized),
            ]);
        }
        Ok(out)
    }

    fn read_vec3_f32(&self, acc_idx: usize) -> Result<Vec<[f32; 3]>, GltfError> {
        let (slice, base_off, stride, acc) =
            self.resolve_accessor_slice(acc_idx, AccessorType::Vec3)?;
        let cs = component_byte_size(acc.component_type)?;
        let mut out = Vec::with_capacity(acc.count);
        for i in 0..acc.count {
            let off = base_off + i * stride;
            out.push([
                read_component_as_f32(slice, off, acc.component_type, acc.normalized),
                read_component_as_f32(slice, off + cs, acc.component_type, acc.normalized),
                read_component_as_f32(slice, off + 2 * cs, acc.component_type, acc.normalized),
            ]);
        }
        Ok(out)
    }

    fn read_flat_f32(&self, acc_idx: usize) -> Result<Vec<f32>, GltfError> {
        let acc = *self
            .accessors
            .get(acc_idx)
            .ok_or(GltfError::AccessorOutOfBounds { index: acc_idx })?;
        let (slice, base_off, stride, acc) = self.resolve_accessor_slice(acc_idx, acc.ty)?;
        let cs = component_byte_size(acc.component_type)?;
        let comps = acc.ty.num_components();
        let mut out = Vec::with_capacity(acc.count * comps);
        for i in 0..acc.count {
            let off = base_off + i * stride;
            for c in 0..comps {
                out.push(read_component_as_f32(
                    slice,
                    off + c * cs,
                    acc.component_type,
                    acc.normalized,
                ));
            }
        }
        Ok(out)
    }

    fn read_indices_u32(&self, acc_idx: usize) -> Result<Vec<u32>, GltfError> {
        let (slice, base_off, stride, acc) =
            self.resolve_accessor_slice(acc_idx, AccessorType::Scalar)?;
        let mut out = Vec::with_capacity(acc.count);
        for i in 0..acc.count {
            let off = base_off + i * stride;
            let idx = match acc.component_type {
                COMP_U8 => slice[off] as u32,
                COMP_U16 => u16::from_le_bytes([slice[off], slice[off + 1]]) as u32,
                COMP_U32 => u32::from_le_bytes([
                    slice[off],
                    slice[off + 1],
                    slice[off + 2],
                    slice[off + 3],
                ]),
                other => return Err(GltfError::UnsupportedComponentType(other)),
            };
            out.push(idx);
        }
        Ok(out)
    }

    fn read_mat4_f32(&self, acc_idx: usize) -> Result<Vec<[[f32; 4]; 4]>, GltfError> {
        let (slice, base_off, stride, acc) =
            self.resolve_accessor_slice(acc_idx, AccessorType::Mat4)?;
        if acc.component_type != COMP_F32 {
            return Err(GltfError::UnsupportedComponentType(acc.component_type));
        }
        let mut out = Vec::with_capacity(acc.count);
        for i in 0..acc.count {
            let off = base_off + i * stride;
            let mut m = [[0.0f32; 4]; 4];
            for col in 0..4 {
                for row in 0..4 {
                    m[col][row] = read_le_f32(slice, off + (col * 4 + row) * 4);
                }
            }
            out.push(m);
        }
        Ok(out)
    }
}

// ============================================================================
// 6. Top-Level `.glb` Parser Entrypoint
// ============================================================================

fn parse_f32_array<const N: usize>(val: &JsonValue) -> Option<[f32; N]> {
    let arr = val.as_array()?;
    if arr.len() < N {
        return None;
    }
    let mut out = [0.0f32; N];
    for i in 0..N {
        out[i] = arr[i].as_f32()?;
    }
    Some(out)
}

/// Parses a binary glTF 2.0 (`.glb`) container into a [`GltfWebScene`].
///
/// Validates the 12-byte header (`"glTF"`, version `2`, total length), slices
/// the mandatory `JSON` chunk and optional `BIN` chunk with overflow-safe
/// bounds checks, and extracts meshes, PBR materials, node hierarchy, skins,
/// and animation channels.
pub fn parse_glb(bytes: &[u8]) -> Result<GltfWebScene, GltfError> {
    if bytes.len() < GLB_HEADER_LEN {
        return Err(GltfError::TooShort);
    }

    let magic = read_le_u32(bytes, 0).ok_or(GltfError::TooShort)?;
    if magic != GLB_MAGIC {
        return Err(GltfError::InvalidMagic(magic));
    }

    let version = read_le_u32(bytes, 4).ok_or(GltfError::TooShort)?;
    if version != GLB_VERSION {
        return Err(GltfError::UnsupportedVersion(version));
    }

    let declared_len = read_le_u32(bytes, 8).ok_or(GltfError::TooShort)? as usize;
    if declared_len < GLB_HEADER_LEN || declared_len > bytes.len() {
        return Err(GltfError::DeclaredLengthMismatch {
            declared: declared_len,
            actual: bytes.len(),
        });
    }

    let container = &bytes[..declared_len];
    let mut cursor = GLB_HEADER_LEN;

    // First chunk MUST be JSON.
    let json_hdr_end = cursor
        .checked_add(GLB_CHUNK_HEADER_LEN)
        .ok_or(GltfError::TruncatedChunk)?;
    if json_hdr_end > container.len() {
        return Err(GltfError::MissingJsonChunk);
    }
    let json_len = read_le_u32(container, cursor).ok_or(GltfError::TruncatedChunk)? as usize;
    let json_type = read_le_u32(container, cursor + 4).ok_or(GltfError::TruncatedChunk)?;
    if json_type != CHUNK_TYPE_JSON {
        return Err(GltfError::MissingJsonChunk);
    }
    let json_end = json_hdr_end
        .checked_add(json_len)
        .ok_or(GltfError::TruncatedChunk)?;
    if json_end > container.len() {
        return Err(GltfError::TruncatedChunk);
    }
    let json_bytes = &container[json_hdr_end..json_end];
    cursor = json_end;

    // Optional BIN chunk (plus skip any unknown trailing chunks safely).
    let mut bin_chunk: Option<&[u8]> = None;
    while cursor < container.len() {
        let hdr_end = cursor
            .checked_add(GLB_CHUNK_HEADER_LEN)
            .ok_or(GltfError::TruncatedChunk)?;
        if hdr_end > container.len() {
            return Err(GltfError::TruncatedChunk);
        }
        let chunk_len = read_le_u32(container, cursor).ok_or(GltfError::TruncatedChunk)? as usize;
        let chunk_type = read_le_u32(container, cursor + 4).ok_or(GltfError::TruncatedChunk)?;
        let payload_end = hdr_end
            .checked_add(chunk_len)
            .ok_or(GltfError::TruncatedChunk)?;
        if payload_end > container.len() {
            return Err(GltfError::TruncatedChunk);
        }
        if chunk_type == CHUNK_TYPE_BIN && bin_chunk.is_none() {
            bin_chunk = Some(&container[hdr_end..payload_end]);
        }
        cursor = payload_end;
    }

    let json_str = core::str::from_utf8(json_bytes)
        .map_err(|_| GltfError::InvalidJsonUtf8)?
        .trim_end_matches(|c| c == ' ' || c == '\0');
    let root = JsonParser::new(json_str).parse_root()?;

    // Asset header
    let asset = root
        .get("asset")
        .ok_or(GltfError::JsonSyntaxError("missing asset object"))?;
    let asset_version = asset
        .get("version")
        .and_then(JsonValue::as_str)
        .ok_or(GltfError::JsonSyntaxError("missing asset.version"))?
        .to_string();
    let generator = asset
        .get("generator")
        .and_then(JsonValue::as_str)
        .map(ToString::to_string);

    // Parse bufferViews
    let mut buffer_views = Vec::new();
    if let Some(arr) = root.get("bufferViews").and_then(JsonValue::as_array) {
        for bv in arr {
            let byte_offset = bv
                .get("byteOffset")
                .and_then(JsonValue::as_usize)
                .unwrap_or(0);
            let byte_length = bv
                .get("byteLength")
                .and_then(JsonValue::as_usize)
                .ok_or(GltfError::JsonSyntaxError("bufferView missing byteLength"))?;
            let byte_stride = bv.get("byteStride").and_then(JsonValue::as_usize);
            buffer_views.push(BufferViewDesc {
                byte_offset,
                byte_length,
                byte_stride,
            });
        }
    }

    // Parse accessors
    let mut accessors = Vec::new();
    if let Some(arr) = root.get("accessors").and_then(JsonValue::as_array) {
        for acc in arr {
            let buffer_view = acc.get("bufferView").and_then(JsonValue::as_usize);
            let byte_offset = acc
                .get("byteOffset")
                .and_then(JsonValue::as_usize)
                .unwrap_or(0);
            let component_type = acc
                .get("componentType")
                .and_then(JsonValue::as_u32)
                .ok_or(GltfError::JsonSyntaxError("accessor missing componentType"))?;
            let count = acc
                .get("count")
                .and_then(JsonValue::as_usize)
                .ok_or(GltfError::JsonSyntaxError("accessor missing count"))?;
            let ty_str = acc
                .get("type")
                .and_then(JsonValue::as_str)
                .ok_or(GltfError::JsonSyntaxError("accessor missing type"))?;
            let ty = AccessorType::from_str(ty_str)?;
            let normalized = acc
                .get("normalized")
                .and_then(JsonValue::as_bool)
                .unwrap_or(false);
            accessors.push(AccessorDesc {
                buffer_view,
                byte_offset,
                component_type,
                count,
                ty,
                normalized,
            });
        }
    }

    let bin_ctx = BinaryContext {
        bin: bin_chunk,
        buffer_views,
        accessors,
    };

    // Parse materials
    let mut materials = Vec::new();
    if let Some(arr) = root.get("materials").and_then(JsonValue::as_array) {
        for mat in arr {
            let mut m = GltfPbrMaterial {
                name: mat
                    .get("name")
                    .and_then(JsonValue::as_str)
                    .unwrap_or("")
                    .to_string(),
                ..GltfPbrMaterial::default()
            };
            if let Some(pbr) = mat.get("pbrMetallicRoughness") {
                if let Some(bc) = pbr.get("baseColorFactor").and_then(parse_f32_array::<4>) {
                    m.base_color_factor = bc;
                }
                if let Some(mf) = pbr.get("metallicFactor").and_then(JsonValue::as_f32) {
                    m.metallic_factor = mf;
                }
                if let Some(rf) = pbr.get("roughnessFactor").and_then(JsonValue::as_f32) {
                    m.roughness_factor = rf;
                }
            }
            if let Some(em) = mat.get("emissiveFactor").and_then(parse_f32_array::<3>) {
                m.emissive_factor = em;
            }
            if let Some(mode) = mat.get("alphaMode").and_then(JsonValue::as_str) {
                m.alpha_mode = match mode {
                    "MASK" => GltfAlphaMode::Mask,
                    "BLEND" => GltfAlphaMode::Blend,
                    _ => GltfAlphaMode::Opaque,
                };
            }
            if let Some(cutoff) = mat.get("alphaCutoff").and_then(JsonValue::as_f32) {
                m.alpha_cutoff = cutoff;
            }
            if let Some(ds) = mat.get("doubleSided").and_then(JsonValue::as_bool) {
                m.double_sided = ds;
            }
            materials.push(m);
        }
    }

    // Parse meshes
    let mut meshes = Vec::new();
    if let Some(arr) = root.get("meshes").and_then(JsonValue::as_array) {
        for mesh_val in arr {
            let name = mesh_val
                .get("name")
                .and_then(JsonValue::as_str)
                .unwrap_or("")
                .to_string();
            let mut primitives = Vec::new();
            if let Some(prims) = mesh_val.get("primitives").and_then(JsonValue::as_array) {
                for prim_val in prims {
                    let attrs = prim_val
                        .get("attributes")
                        .ok_or(GltfError::JsonSyntaxError("primitive missing attributes"))?;
                    let positions = if let Some(pos_idx) =
                        attrs.get("POSITION").and_then(JsonValue::as_usize)
                    {
                        bin_ctx.read_vec3_f32(pos_idx)?
                    } else {
                        Vec::new()
                    };
                    let indices = if let Some(idx_acc) =
                        prim_val.get("indices").and_then(JsonValue::as_usize)
                    {
                        bin_ctx.read_indices_u32(idx_acc)?
                    } else {
                        (0..positions.len() as u32).collect()
                    };
                    let normals = if let Some(norm_idx) =
                        attrs.get("NORMAL").and_then(JsonValue::as_usize)
                    {
                        bin_ctx.read_vec3_f32(norm_idx)?
                    } else {
                        compute_flat_normals(&positions, &indices)
                    };
                    let uvs = if let Some(uv_idx) =
                        attrs.get("TEXCOORD_0").and_then(JsonValue::as_usize)
                    {
                        bin_ctx.read_vec2_f32(uv_idx)?
                    } else {
                        Vec::new()
                    };
                    let material_index = prim_val.get("material").and_then(JsonValue::as_usize);
                    primitives.push(GltfPrimitive {
                        positions,
                        normals,
                        uvs,
                        indices,
                        material_index,
                    });
                }
            }
            meshes.push(GltfMesh { name, primitives });
        }
    }

    // Parse nodes
    let mut nodes = Vec::new();
    if let Some(arr) = root.get("nodes").and_then(JsonValue::as_array) {
        for node_val in arr {
            let mut node = GltfNode {
                name: node_val
                    .get("name")
                    .and_then(JsonValue::as_str)
                    .unwrap_or("")
                    .to_string(),
                mesh: node_val.get("mesh").and_then(JsonValue::as_usize),
                skin: node_val.get("skin").and_then(JsonValue::as_usize),
                ..GltfNode::default()
            };
            if let Some(ch_arr) = node_val.get("children").and_then(JsonValue::as_array) {
                for ch in ch_arr {
                    if let Some(idx) = ch.as_usize() {
                        node.children.push(idx);
                    }
                }
            }
            if let Some(t) = node_val.get("translation").and_then(parse_f32_array::<3>) {
                node.translation = t;
            }
            if let Some(r) = node_val.get("rotation").and_then(parse_f32_array::<4>) {
                node.rotation = quat_normalize(r);
            }
            if let Some(s) = node_val.get("scale").and_then(parse_f32_array::<3>) {
                node.scale = s;
            }
            if let Some(m16) = node_val.get("matrix").and_then(parse_f32_array::<16>) {
                node.matrix = Some([
                    [m16[0], m16[1], m16[2], m16[3]],
                    [m16[4], m16[5], m16[6], m16[7]],
                    [m16[8], m16[9], m16[10], m16[11]],
                    [m16[12], m16[13], m16[14], m16[15]],
                ]);
            }
            nodes.push(node);
        }
    }

    // Populate parent back-links and validate hierarchy (no OOB indices or cycles).
    let node_count = nodes.len();
    let mut child_links: Vec<(usize, usize)> = Vec::new();
    for (p_idx, node) in nodes.iter().enumerate() {
        for &c_idx in &node.children {
            if c_idx >= node_count || c_idx == p_idx {
                return Err(GltfError::InvalidHierarchy);
            }
            child_links.push((p_idx, c_idx));
        }
    }
    for (p_idx, c_idx) in child_links {
        if nodes[c_idx].parent.is_some() {
            return Err(GltfError::InvalidHierarchy);
        }
        nodes[c_idx].parent = Some(p_idx);
    }
    // Cycle detection via parent-chain walk bounded by `node_count`.
    for i in 0..node_count {
        let mut cur = nodes[i].parent;
        let mut steps = 0usize;
        while let Some(p) = cur {
            steps += 1;
            if steps > node_count {
                return Err(GltfError::InvalidHierarchy);
            }
            cur = nodes[p].parent;
        }
    }

    // Parse default scene root nodes
    let mut root_nodes = Vec::new();
    let scene_idx = root.get("scene").and_then(JsonValue::as_usize).unwrap_or(0);
    if let Some(scenes) = root.get("scenes").and_then(JsonValue::as_array) {
        if let Some(sc) = scenes.get(scene_idx) {
            if let Some(rn) = sc.get("nodes").and_then(JsonValue::as_array) {
                for n in rn {
                    if let Some(idx) = n.as_usize() {
                        if idx >= node_count {
                            return Err(GltfError::InvalidHierarchy);
                        }
                        root_nodes.push(idx);
                    }
                }
            }
        }
    }

    // Parse skins
    let mut skins = Vec::new();
    if let Some(arr) = root.get("skins").and_then(JsonValue::as_array) {
        for skin_val in arr {
            let name = skin_val
                .get("name")
                .and_then(JsonValue::as_str)
                .unwrap_or("")
                .to_string();
            let skeleton = skin_val.get("skeleton").and_then(JsonValue::as_usize);
            let mut joints = Vec::new();
            if let Some(j_arr) = skin_val.get("joints").and_then(JsonValue::as_array) {
                for j in j_arr {
                    if let Some(idx) = j.as_usize() {
                        joints.push(idx);
                    }
                }
            }
            let inverse_bind_matrices = if let Some(ibm_acc) = skin_val
                .get("inverseBindMatrices")
                .and_then(JsonValue::as_usize)
            {
                bin_ctx.read_mat4_f32(ibm_acc)?
            } else {
                vec![mat4_identity(); joints.len()]
            };
            skins.push(GltfSkin {
                name,
                skeleton,
                joints,
                inverse_bind_matrices,
            });
        }
    }

    // Parse animations -> flattened GltfAnimChannel list
    let mut anim_channels = Vec::new();
    if let Some(arr) = root.get("animations").and_then(JsonValue::as_array) {
        for anim_val in arr {
            let anim_name = anim_val
                .get("name")
                .and_then(JsonValue::as_str)
                .unwrap_or("")
                .to_string();
            let samplers = anim_val
                .get("samplers")
                .and_then(JsonValue::as_array)
                .unwrap_or(&[]);
            let channels = anim_val
                .get("channels")
                .and_then(JsonValue::as_array)
                .unwrap_or(&[]);

            for ch in channels {
                let Some(sampler_idx) = ch.get("sampler").and_then(JsonValue::as_usize) else {
                    continue;
                };
                let Some(sampler) = samplers.get(sampler_idx) else {
                    continue;
                };
                let Some(target) = ch.get("target") else {
                    continue;
                };
                let Some(target_node) = target.get("node").and_then(JsonValue::as_usize) else {
                    continue;
                };
                let Some(path_str) = target.get("path").and_then(JsonValue::as_str) else {
                    continue;
                };
                let path = match path_str {
                    "translation" => GltfAnimPath::Translation,
                    "rotation" => GltfAnimPath::Rotation,
                    "scale" => GltfAnimPath::Scale,
                    "weights" => GltfAnimPath::Weights,
                    _ => continue,
                };
                let interpolation = match sampler
                    .get("interpolation")
                    .and_then(JsonValue::as_str)
                    .unwrap_or("LINEAR")
                {
                    "STEP" => GltfInterpolation::Step,
                    "CUBICSPLINE" => GltfInterpolation::CubicSpline,
                    _ => GltfInterpolation::Linear,
                };
                let input_acc = sampler
                    .get("input")
                    .and_then(JsonValue::as_usize)
                    .ok_or(GltfError::JsonSyntaxError("sampler missing input"))?;
                let output_acc = sampler
                    .get("output")
                    .and_then(JsonValue::as_usize)
                    .ok_or(GltfError::JsonSyntaxError("sampler missing output"))?;

                let times = bin_ctx.read_scalar_f32(input_acc)?;
                let values = bin_ctx.read_flat_f32(output_acc)?;
                anim_channels.push(GltfAnimChannel {
                    animation_name: anim_name.clone(),
                    target_node,
                    path,
                    interpolation,
                    times,
                    values,
                });
            }
        }
    }

    Ok(GltfWebScene {
        asset_version,
        generator,
        root_nodes,
        nodes,
        meshes,
        materials,
        skins,
        anim_channels,
    })
}

// ============================================================================
// 7. Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::format;

    /// Packs a JSON string and optional BIN payload into a valid spec-compliant
    /// 4-byte-aligned GLB container.
    fn build_glb(json: &str, bin: Option<&[u8]>) -> Vec<u8> {
        let mut json_bytes = json.as_bytes().to_vec();
        while json_bytes.len() % 4 != 0 {
            json_bytes.push(b' ');
        }

        let mut bin_bytes = bin.map(|b| b.to_vec());
        if let Some(ref mut b) = bin_bytes {
            while b.len() % 4 != 0 {
                b.push(0);
            }
        }

        let total_len = GLB_HEADER_LEN
            + GLB_CHUNK_HEADER_LEN
            + json_bytes.len()
            + bin_bytes
                .as_ref()
                .map_or(0, |b| GLB_CHUNK_HEADER_LEN + b.len());

        let mut out = Vec::with_capacity(total_len);
        out.extend_from_slice(&GLB_MAGIC.to_le_bytes());
        out.extend_from_slice(&GLB_VERSION.to_le_bytes());
        out.extend_from_slice(&(total_len as u32).to_le_bytes());

        out.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
        out.extend_from_slice(&CHUNK_TYPE_JSON.to_le_bytes());
        out.extend_from_slice(&json_bytes);

        if let Some(b) = bin_bytes {
            out.extend_from_slice(&(b.len() as u32).to_le_bytes());
            out.extend_from_slice(&CHUNK_TYPE_BIN.to_le_bytes());
            out.extend_from_slice(&b);
        }
        out
    }

    fn push_f32s(buf: &mut Vec<u8>, vals: &[f32]) -> (usize, usize) {
        let off = buf.len();
        for &v in vals {
            buf.extend_from_slice(&v.to_le_bytes());
        }
        (off, buf.len() - off)
    }

    fn push_u16s(buf: &mut Vec<u8>, vals: &[u16]) -> (usize, usize) {
        let off = buf.len();
        for &v in vals {
            buf.extend_from_slice(&v.to_le_bytes());
        }
        let len = buf.len() - off;
        while buf.len() % 4 != 0 {
            buf.push(0);
        }
        (off, len)
    }

    #[test]
    fn parse_synthetic_glb_scene_hierarchy_pbr_skin_and_animation() {
        let mut bin = Vec::new();
        // 0: POSITION (3 vertices)
        let (pos_off, pos_len) = push_f32s(
            &mut bin,
            &[-0.5, -0.5, 0.0, 0.5, -0.5, 0.0, 0.0, 0.5, 0.0],
        );
        // 1: NORMAL (3 vertices)
        let (nrm_off, nrm_len) = push_f32s(
            &mut bin,
            &[0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0],
        );
        // 2: TEXCOORD_0 (3 vertices)
        let (uv_off, uv_len) = push_f32s(&mut bin, &[0.0, 0.0, 1.0, 0.0, 0.5, 1.0]);
        // 3: INDICES (3 u16s)
        let (idx_off, idx_len) = push_u16s(&mut bin, &[0, 1, 2]);
        // 4: Animation times (2 keyframes: 0.0s, 2.0s)
        let (time_off, time_len) = push_f32s(&mut bin, &[0.0, 2.0]);
        // 5: Animation translation values ([0,0,0] -> [4,2,0])
        let (tr_off, tr_len) = push_f32s(&mut bin, &[0.0, 0.0, 0.0, 4.0, 2.0, 0.0]);
        // 6: Inverse bind matrix (1 identity mat4)
        let (ibm_off, ibm_len) = push_f32s(
            &mut bin,
            &[
                1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
            ],
        );

        let json = format!(
            r#"{{
              "asset": {{ "version": "2.0", "generator": "sex-gl-test" }},
              "scene": 0,
              "scenes": [{{ "nodes": [0] }}],
              "nodes": [
                {{ "name": "Root", "translation": [1.0, 2.0, 3.0], "scale": [2.0, 2.0, 2.0], "children": [1] }},
                {{ "name": "ChildMesh", "translation": [0.5, 0.0, 0.0], "mesh": 0, "skin": 0 }}
              ],
              "materials": [{{
                "name": "GoldPBR",
                "pbrMetallicRoughness": {{
                  "baseColorFactor": [1.0, 0.8, 0.2, 0.9],
                  "metallicFactor": 0.95,
                  "roughnessFactor": 0.25
                }},
                "emissiveFactor": [0.1, 0.05, 0.0],
                "alphaMode": "MASK",
                "alphaCutoff": 0.4,
                "doubleSided": true
              }}],
              "meshes": [{{
                "name": "Tri",
                "primitives": [{{
                  "attributes": {{ "POSITION": 0, "NORMAL": 1, "TEXCOORD_0": 2 }},
                  "indices": 3,
                  "material": 0
                }}]
              }}],
              "skins": [{{
                "name": "Armature",
                "skeleton": 0,
                "joints": [0],
                "inverseBindMatrices": 6
              }}],
              "animations": [{{
                "name": "Slide",
                "samplers": [{{ "input": 4, "output": 5, "interpolation": "LINEAR" }}],
                "channels": [{{ "sampler": 0, "target": {{ "node": 0, "path": "translation" }} }}]
              }}],
              "bufferViews": [
                {{ "buffer": 0, "byteOffset": {pos_off}, "byteLength": {pos_len} }},
                {{ "buffer": 0, "byteOffset": {nrm_off}, "byteLength": {nrm_len} }},
                {{ "buffer": 0, "byteOffset": {uv_off}, "byteLength": {uv_len} }},
                {{ "buffer": 0, "byteOffset": {idx_off}, "byteLength": {idx_len} }},
                {{ "buffer": 0, "byteOffset": {time_off}, "byteLength": {time_len} }},
                {{ "buffer": 0, "byteOffset": {tr_off}, "byteLength": {tr_len} }},
                {{ "buffer": 0, "byteOffset": {ibm_off}, "byteLength": {ibm_len} }}
              ],
              "accessors": [
                {{ "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3" }},
                {{ "bufferView": 1, "componentType": 5126, "count": 3, "type": "VEC3" }},
                {{ "bufferView": 2, "componentType": 5126, "count": 3, "type": "VEC2" }},
                {{ "bufferView": 3, "componentType": 5123, "count": 3, "type": "SCALAR" }},
                {{ "bufferView": 4, "componentType": 5126, "count": 2, "type": "SCALAR" }},
                {{ "bufferView": 5, "componentType": 5126, "count": 2, "type": "VEC3" }},
                {{ "bufferView": 6, "componentType": 5126, "count": 1, "type": "MAT4" }}
              ]
            }}"#
        );

        let glb = build_glb(&json, Some(&bin));
        let mut scene = parse_glb(&glb).expect("valid synthetic GLB should parse");

        assert_eq!(scene.asset_version, "2.0");
        assert_eq!(scene.generator.as_deref(), Some("sex-gl-test"));
        assert_eq!(scene.root_nodes, vec![0]);
        assert_eq!(scene.nodes.len(), 2);
        assert_eq!(scene.nodes[1].parent, Some(0));

        // Mesh extraction
        assert_eq!(scene.meshes.len(), 1);
        let prim = &scene.meshes[0].primitives[0];
        assert_eq!(prim.positions.len(), 3);
        assert_eq!(prim.normals.len(), 3);
        assert_eq!(prim.uvs.len(), 3);
        assert_eq!(prim.indices, vec![0, 1, 2]);
        assert_eq!(prim.uvs[2], [0.5, 1.0]);

        // Hierarchy world matrix: Root translates [1,2,3] & scales 2x; Child translates [0.5,0,0]
        // Expected child world translation = [1 + 2*0.5, 2, 3] = [2.0, 2.0, 3.0]
        let world = scene.compute_world_matrices();
        assert!((world[1][3][0] - 2.0).abs() < 1e-5);
        assert!((world[1][3][1] - 2.0).abs() < 1e-5);
        assert!((world[1][3][2] - 3.0).abs() < 1e-5);

        // PBR material -> ThreeMaterial::Standard
        assert_eq!(scene.materials.len(), 1);
        let three_mat = scene.materials[0].to_three_material();
        match three_mat {
            ThreeMaterial::Standard(std_mat) => {
                assert!((std_mat.color[0] - 1.0).abs() < 1e-5);
                assert!((std_mat.color[1] - 0.8).abs() < 1e-5);
                assert!((std_mat.metalness - 0.95).abs() < 1e-5);
                assert!((std_mat.roughness - 0.25).abs() < 1e-5);
                assert!((std_mat.alpha_test - 0.4).abs() < 1e-5);
                assert!((std_mat.opacity - 0.9).abs() < 1e-5);
            }
            _ => panic!("expected ThreeMaterial::Standard"),
        }

        // Skin extraction
        assert_eq!(scene.skins.len(), 1);
        assert_eq!(scene.skins[0].joints, vec![0]);
        assert_eq!(scene.skins[0].inverse_bind_matrices, vec![mat4_identity()]);

        // Animation channel sampling at t = 1.0s (midpoint -> [2.0, 1.0, 0.0])
        assert_eq!(scene.anim_channels.len(), 1);
        scene.apply_animation(1.0);
        assert!((scene.nodes[0].translation[0] - 2.0).abs() < 1e-5);
        assert!((scene.nodes[0].translation[1] - 1.0).abs() < 1e-5);
        let world_anim = scene.compute_world_matrices();
        // Child world x = 2.0 + 2.0 * 0.5 = 3.0
        assert!((world_anim[1][3][0] - 3.0).abs() < 1e-5);

        // Renderables build cleanly for ThreeJsMesh
        let renderables = scene.build_threejs_renderables();
        assert_eq!(renderables.len(), 1);
        let mesh_ref = renderables[0].as_threejs_mesh();
        assert_eq!(mesh_ref.vertices.len(), 3);
        assert_eq!(mesh_ref.indices, &[[0, 1, 2]]);
    }

    #[test]
    fn reject_truncated_and_corrupted_glb_containers() {
        // 1. Too short (< 12 bytes)
        assert_eq!(parse_glb(&[0u8; 8]), Err(GltfError::TooShort));

        // 2. Bad magic
        let mut bad_magic = build_glb(r#"{"asset":{"version":"2.0"}}"#, None);
        bad_magic[0] = b'X';
        assert!(matches!(parse_glb(&bad_magic), Err(GltfError::InvalidMagic(_))));

        // 3. Unsupported version (v1)
        let mut bad_ver = build_glb(r#"{"asset":{"version":"2.0"}}"#, None);
        bad_ver[4..8].copy_from_slice(&1u32.to_le_bytes());
        assert_eq!(parse_glb(&bad_ver), Err(GltfError::UnsupportedVersion(1)));

        // 4. Declared length exceeds actual slice (truncated file)
        let valid = build_glb(r#"{"asset":{"version":"2.0"}}"#, None);
        let truncated = &valid[..valid.len() - 4];
        assert!(matches!(
            parse_glb(truncated),
            Err(GltfError::DeclaredLengthMismatch { .. })
        ));

        // 5. Truncated JSON chunk length inside valid total length
        let mut bad_chunk = valid.clone();
        bad_chunk[12..16].copy_from_slice(&9999u32.to_le_bytes());
        assert_eq!(parse_glb(&bad_chunk), Err(GltfError::TruncatedChunk));

        // 6. Wrong first chunk type (BIN instead of JSON)
        let mut wrong_type = valid.clone();
        wrong_type[16..20].copy_from_slice(&CHUNK_TYPE_BIN.to_le_bytes());
        assert_eq!(parse_glb(&wrong_type), Err(GltfError::MissingJsonChunk));

        // 7. Invalid UTF-8 in JSON chunk
        let mut bad_utf8 = valid.clone();
        bad_utf8[20] = 0xFF;
        bad_utf8[21] = 0xFE;
        assert_eq!(parse_glb(&bad_utf8), Err(GltfError::InvalidJsonUtf8));

        // 8. Accessor / BufferView out of bounds of BIN chunk
        let oob_json = r#"{
          "asset": { "version": "2.0" },
          "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0 } }] }],
          "bufferViews": [{ "buffer": 0, "byteOffset": 0, "byteLength": 1024 }],
          "accessors": [{ "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3" }]
        }"#;
        let oob_glb = build_glb(oob_json, Some(&[0u8; 16]));
        assert_eq!(
            parse_glb(&oob_glb),
            Err(GltfError::BufferViewOutOfBounds { index: 0 })
        );

        // 9. Cyclic node hierarchy rejected
        let cycle_json = r#"{
          "asset": { "version": "2.0" },
          "nodes": [
            { "children": [1] },
            { "children": [0] }
          ]
        }"#;
        let cycle_glb = build_glb(cycle_json, None);
        assert_eq!(parse_glb(&cycle_glb), Err(GltfError::InvalidHierarchy));
    }

    #[test]
    fn glb_omitted_normals_and_indices_auto_generated() {
        let mut bin = Vec::new();
        let (pos_off, pos_len) = push_f32s(
            &mut bin,
            &[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0],
        );
        let json = format!(
            r#"{{
              "asset": {{ "version": "2.0" }},
              "meshes": [{{ "primitives": [{{ "attributes": {{ "POSITION": 0 }} }}] }}],
              "bufferViews": [{{ "buffer": 0, "byteOffset": {pos_off}, "byteLength": {pos_len} }}],
              "accessors": [{{ "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3" }}]
            }}"#
        );
        let glb = build_glb(&json, Some(&bin));
        let scene = parse_glb(&glb).expect("parse ok");
        let prim = &scene.meshes[0].primitives[0];
        assert_eq!(prim.indices, vec![0, 1, 2]);
        assert_eq!(prim.normals.len(), 3);
        // Cross product of (1,0,0) x (0,1,0) = (0,0,1)
        for n in &prim.normals {
            assert!((n[2] - 1.0).abs() < 1e-5);
        }
    }
}
