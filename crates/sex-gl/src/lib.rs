// SPDX-License-Identifier: GPL-3.0-only
//! Software WebGL: GLSL ES shaders translated for naga and run by an interpreter, drawn
//! by a rasterizer with depth testing, blending and textures.
//!
//! [`Context`] mirrors the WebGL 1 API with integer object names chosen by the caller.
#![no_std]
extern crate alloc;

pub mod canvas_gl_bridge;
pub mod exec;
pub mod glsl;
pub mod gltf_loader_web;
pub mod gpu;
pub mod post_process;
pub mod program;
pub mod raster;
pub mod threejs_materials;
pub mod threejs_scene_graph;
pub mod webgl2_ext;
pub mod webgl2_glsl300;
pub mod webgpu_compute;
pub mod webxr_stereo;
pub mod wgsl_webgpu_render;

pub use gltf_loader_web::{
    parse_glb, trs_to_mat4, GltfAlphaMode, GltfAnimChannel, GltfAnimPath, GltfError,
    GltfInterpolation, GltfMesh, GltfNode, GltfPbrMaterial, GltfPrimitive, GltfSkin,
    GltfThreeJsRenderable, GltfWebScene, CHUNK_TYPE_BIN, CHUNK_TYPE_JSON, GLB_HEADER_LEN,
    GLB_MAGIC, GLB_VERSION,
};
pub use post_process::{
    aces_filmic_safe, sanitize_hdr_channel, PostProcessConfig, PostProcessError,
    PostProcessPipeline,
};

pub use canvas_gl_bridge::{
    Canvas3dAttributes, Canvas3dContext, Canvas3dError, Canvas3dStats, CanvasContextKind,
    CanvasLifecycleEvent, ContextLossReason, ContextLossState, DisplaySurfaceView, Rgba8Swapchain,
    ThreeJsMesh, ThreeJsPassParams, ThreeJsPassReport, ThreeJsVertex, WebGpuDispatchReport,
    WebXrStereoReport,
};

pub use threejs_materials::{
    aces_filmic_tone_map, brdf_blinn_phong, brdf_ggx, d_ggx, distance_attenuation,
    encode_output_rgba8, f_schlick, f_schlick_roughness, f_schlick_scalar, linear_to_srgb,
    linear_to_srgb_channel, mat4_identity, mat4_look_at, mat4_mul, mat4_mul_vec4, mat4_ortho,
    pack_rgba8_u32, shade_basic, shade_lambert, shade_phong, shade_physical, shade_standard,
    shade_surface, spot_attenuation, srgb_to_linear, srgb_to_linear_channel, tone_map,
    v_ggx_smith_correlated, AmbientLight, DirectionalLight, HemisphereLight, MeshBasicMaterial,
    MeshLambertMaterial, MeshPhongMaterial, MeshPhysicalMaterial, MeshStandardMaterial, PointLight,
    RenderOutputConfig, SceneLights, ShaderOutput, ShadowMap2D, SpotLight, SurfaceInput,
    ThreeMaterial, ToneMapping, DEFAULT_DIELECTRIC_F0, MIN_ROUGHNESS, RECIPROCAL_PI,
};
pub use webgl2_ext::{
    CubeFace, CubeMapTexture, FilterMode, InstanceAttribOffset, InstancedDrawCall,
    InstancedDrawKind, MipLevel, MipTexture, Std140Layout, Std140Type, UboBinding,
    UboBindingTable, UboError, VertexArrayObject, VertexArrayTable, VertexAttribBinding, WrapMode,
};
pub use webgpu_compute::{
    execute_render_bundles, BarrierTracker, BindGroup, BindGroupEntry, BindGroupLayout,
    BindGroupLayoutEntry, BindingResource, BindingType, BufferAccess, BufferUsage, ComputePass,
    ComputePassSummary, ComputePipeline, DispatchRecord, HazardKind, IndexFormat, MemoryBarrier,
    RenderBundle, RenderBundleCommand, RenderBundleDescriptor, RenderBundleEncoder,
    RenderBundleSink, ShaderStage, ShaderStageFlags, TextureFormat, WebGpuError, WorkgroupAxis,
    MAX_BINDINGS_PER_GROUP, MAX_BIND_GROUPS, MAX_COMPUTE_WORKGROUPS_PER_DIMENSION,
    MAX_STORAGE_BUFFER_BINDING_SIZE, MAX_UNIFORM_BUFFER_BINDING_SIZE, MAX_VERTEX_BUFFERS,
    MIN_STORAGE_BUFFER_OFFSET_ALIGNMENT, MIN_UNIFORM_BUFFER_OFFSET_ALIGNMENT,
};
pub use webxr_stereo::{
    quat_conjugate, quat_from_axis_angle, quat_mul, quat_normalize, quat_rotate_vec3, quat_slerp,
    xr_mat4_mul, xr_mat4_mul_vec4, FoveationConfig, FoveationGrid, FoveationTier, ProjectionZMode,
    XrEye, XrFov, XrFrame, XrGamepadButton, XrGamepadState, XrHandJoint, XrHandPose, XrHandedness,
    XrInputEvent, XrInputEventKind, XrInputSource, XrInputTracker, XrJointPose, XrReferenceSpace,
    XrRenderState, XrRigidTransform, XrSession, XrSessionMode, XrTargetRayMode, XrView,
    XrViewerPose, XrViewport, XrVisibilityState, DEFAULT_DEPTH_FAR, DEFAULT_DEPTH_NEAR,
    DEFAULT_FLOOR_HEIGHT_METERS, DEFAULT_IPD_METERS, XR_HAND_JOINT_COUNT,
};

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use exec::{Io, Textures};
use glsl::{SamplerKind, Stage};
use program::{Program, Shader};
use raster::{gl as rg, Fixed, Frag, Shade, Target, Vert};

/// WebGL enums the context reads.
pub mod enums {
    pub const DEPTH_BUFFER_BIT: u32 = 0x0100;
    pub const STENCIL_BUFFER_BIT: u32 = 0x0400;
    pub const COLOR_BUFFER_BIT: u32 = 0x4000;
    pub const ARRAY_BUFFER: u32 = 0x8892;
    pub const ELEMENT_ARRAY_BUFFER: u32 = 0x8893;
    pub const BYTE: u32 = 0x1400;
    pub const UNSIGNED_BYTE: u32 = 0x1401;
    pub const SHORT: u32 = 0x1402;
    pub const UNSIGNED_SHORT: u32 = 0x1403;
    pub const INT: u32 = 0x1404;
    pub const UNSIGNED_INT: u32 = 0x1405;
    pub const FLOAT: u32 = 0x1406;
    pub const HALF_FLOAT: u32 = 0x140B;
    pub const HALF_FLOAT_OES: u32 = 0x8D61;
    pub const UNSIGNED_SHORT_4_4_4_4: u32 = 0x8033;
    pub const UNSIGNED_SHORT_5_5_5_1: u32 = 0x8034;
    pub const UNSIGNED_SHORT_5_6_5: u32 = 0x8363;
    pub const CULL_FACE: u32 = 0x0B44;
    pub const BLEND: u32 = 0x0BE2;
    pub const DEPTH_TEST: u32 = 0x0B71;
    pub const SCISSOR_TEST: u32 = 0x0C11;
    pub const POLYGON_OFFSET_FILL: u32 = 0x8037;
    pub const CW: u32 = 0x0900;
    pub const CCW: u32 = 0x0901;
    pub const TEXTURE_2D: u32 = 0x0DE1;
    pub const TEXTURE_CUBE_MAP: u32 = 0x8513;
    pub const TEXTURE_3D: u32 = 0x806F;
    pub const TEXTURE_2D_ARRAY: u32 = 0x8C1A;
    pub const TEXTURE_CUBE_MAP_POSITIVE_X: u32 = 0x8515;
    pub const COLOR_ATTACHMENT0: u32 = 0x8CE0;
    pub const TEXTURE0: u32 = 0x84C0;
    pub const TEXTURE_MAG_FILTER: u32 = 0x2800;
    pub const TEXTURE_MIN_FILTER: u32 = 0x2801;
    pub const TEXTURE_WRAP_S: u32 = 0x2802;
    pub const TEXTURE_WRAP_T: u32 = 0x2803;
    pub const NEAREST: u32 = 0x2600;
    pub const LINEAR: u32 = 0x2601;
    pub const NEAREST_MIPMAP_NEAREST: u32 = 0x2700;
    pub const LINEAR_MIPMAP_NEAREST: u32 = 0x2701;
    pub const NEAREST_MIPMAP_LINEAR: u32 = 0x2702;
    pub const LINEAR_MIPMAP_LINEAR: u32 = 0x2703;
    pub const REPEAT: u32 = 0x2901;
    pub const CLAMP_TO_EDGE: u32 = 0x812F;
    pub const MIRRORED_REPEAT: u32 = 0x8370;
    pub const ALPHA: u32 = 0x1906;
    pub const RGB: u32 = 0x1907;
    pub const RGBA: u32 = 0x1908;
    pub const LUMINANCE: u32 = 0x1909;
    pub const LUMINANCE_ALPHA: u32 = 0x190A;
    pub const RED: u32 = 0x1903;
    pub const RG: u32 = 0x8227;
    pub const RED_INTEGER: u32 = 0x8D94;
    pub const RG_INTEGER: u32 = 0x8228;
    pub const RGB_INTEGER: u32 = 0x8D98;
    pub const RGBA_INTEGER: u32 = 0x8D99;
    pub const UNPACK_ALIGNMENT: u32 = 0x0CF5;
    pub const UNPACK_FLIP_Y_WEBGL: u32 = 0x9240;
    pub const UNPACK_PREMULTIPLY_ALPHA_WEBGL: u32 = 0x9241;
    pub const NO_ERROR: u32 = 0;
    pub const INVALID_ENUM: u32 = 0x0500;
    pub const INVALID_VALUE: u32 = 0x0501;
    pub const INVALID_OPERATION: u32 = 0x0502;
    pub const VERTEX_SHADER: u32 = 0x8B31;
    pub const FRAGMENT_SHADER: u32 = 0x8B30;
}
use enums::*;

pub const MAX_ATTRIBS: usize = 16;
pub const MAX_UNITS: usize = 16;
/// Largest texture or drawing-buffer side.
pub const MAX_SIZE: u32 = 4096;

/// Runs `f(i)` for every `i` in `0..n`, on several cores at once if it can.
pub type Parallel = fn(usize, &(dyn Fn(usize) + Sync));

static PARALLEL_FN: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);
static PARALLEL_CORES: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(1);

/// Draws covering at least this many pixels are split across cores.
const PARALLEL_PIXELS: u64 = 24_000;

/// Lets draws run on `cores` cores through `run` (the program's thread pool).
pub fn set_parallel(run: Parallel, cores: usize) {
    PARALLEL_FN.store(run as usize, core::sync::atomic::Ordering::Relaxed);
    PARALLEL_CORES.store(cores.max(1), core::sync::atomic::Ordering::Relaxed);
}

fn parallel() -> (Option<Parallel>, usize) {
    let f = PARALLEL_FN.load(core::sync::atomic::Ordering::Relaxed);
    // SAFETY: only `set_parallel` stores here, and it stores a `Parallel`.
    let run = (f != 0).then(|| unsafe { core::mem::transmute::<usize, Parallel>(f) });
    (run, PARALLEL_CORES.load(core::sync::atomic::Ordering::Relaxed))
}
/// Mip levels a texture keeps (4096 down to 1).
pub const MAX_LEVELS: usize = 13;

#[derive(Clone, Copy, Debug)]
pub struct Attrib {
    pub enabled: bool,
    pub buffer: u32,
    pub size: u32,
    pub ty: u32,
    pub normalized: bool,
    pub stride: u32,
    pub offset: u32,
    pub divisor: u32,
    /// Integer components reach the shader as integers (vertexAttribIPointer, WebGPU
    /// uint/sint formats), not converted to floats.
    pub integer: bool,
}

impl Default for Attrib {
    fn default() -> Self { Self { enabled: false, buffer: 0, size: 4, ty: FLOAT, normalized: false, stride: 0, offset: 0, divisor: 0, integer: false } }
}

#[derive(Clone, Default)]
pub struct Vao {
    pub element: u32,
    pub attribs: [Attrib; MAX_ATTRIBS],
}

/// One texture image; row 0 is t = 0. Normalized textures keep RGBA8 in `px`
/// (`r | g << 8 | b << 16 | a << 24`); float and integer ones keep four 32-bit lanes per
/// texel in `raw` (f32, u32 or i32 bits).
#[derive(Clone, Default)]
pub struct Level {
    pub width: u32,
    pub height: u32,
    pub px: Vec<u32>,
    pub class: Class,
    pub raw: Vec<u32>,
}

/// What a texture's texels hold.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum Class {
    #[default]
    Norm,
    Float,
    Uint,
    Int,
}

impl Class {
    /// The class texImage2D's format and type give.
    pub fn of(format: u32, ty: u32) -> Class {
        let integer = matches!(format, RED_INTEGER | RG_INTEGER | RGB_INTEGER | RGBA_INTEGER);
        match ty {
            _ if integer => if matches!(ty, BYTE | SHORT | INT) { Class::Int } else { Class::Uint },
            FLOAT | HALF_FLOAT | HALF_FLOAT_OES => Class::Float,
            _ => Class::Norm,
        }
    }
}

impl Level {
    /// The next mip level: half the size (at least 1), each texel the mean of the 2x2
    /// texels it covers.
    fn halved(&self) -> Level {
        let (w, h) = ((self.width / 2).max(1), (self.height / 2).max(1));
        let (sw, sh) = (self.width as usize, self.height as usize);
        let at = |x: usize, y: usize| y.min(sh - 1) * sw + x.min(sw - 1);
        let mut out = Level { width: w, height: h, class: self.class, ..Level::default() };
        for y in 0..h as usize {
            for x in 0..w as usize {
                let four = [at(2 * x, 2 * y), at(2 * x + 1, 2 * y), at(2 * x, 2 * y + 1), at(2 * x + 1, 2 * y + 1)];
                if self.class == Class::Norm {
                    let mut p = 0u32;
                    for s in [0, 8, 16, 24] {
                        let sum: u32 = four.iter().map(|&i| (self.px[i] >> s) & 0xFF).sum();
                        p |= ((sum + 2) / 4) << s;
                    }
                    out.px.push(p);
                } else {
                    for k in 0..4 {
                        let sum: f32 = four.iter().map(|&i| f32::from_bits(self.raw[4 * i + k])).sum();
                        out.raw.push((sum * 0.25).to_bits());
                    }
                }
            }
        }
        out
    }

    /// The texel's four lanes as a shader reads them.
    fn bits(&self, x: i32, y: i32) -> [u32; 4] {
        let i = (y as u32 * self.width + x as u32) as usize;
        match self.class {
            Class::Norm => {
                let p = self.px[i];
                [0, 8, 16, 24].map(|s| (((p >> s) & 0xFF) as f32 / 255.0).to_bits())
            }
            _ => [self.raw[4 * i], self.raw[4 * i + 1], self.raw[4 * i + 2], self.raw[4 * i + 3]],
        }
    }
}

#[derive(Clone)]
pub struct Texture {
    pub target: u32,
    /// Level 0 of each face (one for 2D, six for cube maps).
    pub faces: Vec<Level>,
    /// Levels 1.. of each face (2D and cube maps), from generateMipmap or uploads.
    pub mips: Vec<Vec<Level>>,
    pub min_filter: u32,
    pub mag_filter: u32,
    pub wrap_s: u32,
    pub wrap_t: u32,
}

impl Texture {
    fn new(target: u32) -> Self {
        Texture { target, faces: vec![Level::default(); match target { TEXTURE_CUBE_MAP => 6, TEXTURE_3D | TEXTURE_2D_ARRAY => 0, _ => 1 }], mips: Vec::new(), min_filter: 0x2702, mag_filter: LINEAR, wrap_s: REPEAT, wrap_t: REPEAT }
    }

    fn complete(&self) -> bool { !self.faces.is_empty() && self.faces.iter().all(|f| f.width > 0 && f.height > 0) }

    /// Layers (2D arrays) or slices (3D): one level each.
    fn layered(&self) -> bool { matches!(self.target, TEXTURE_3D | TEXTURE_2D_ARRAY) }

    fn fetch(l: &Level, x: i32, y: i32) -> [f32; 4] {
        let i = (y as u32 * l.width + x as u32) as usize;
        match l.class {
            Class::Norm => {
                let p = l.px[i];
                [(p & 0xFF) as f32 / 255.0, ((p >> 8) & 0xFF) as f32 / 255.0, ((p >> 16) & 0xFF) as f32 / 255.0, (p >> 24) as f32 / 255.0]
            }
            Class::Float => [0, 1, 2, 3].map(|k| f32::from_bits(l.raw[4 * i + k])),
            Class::Uint => [0, 1, 2, 3].map(|k| l.raw[4 * i + k] as f32),
            Class::Int => [0, 1, 2, 3].map(|k| l.raw[4 * i + k] as i32 as f32),
        }
    }

    fn level(&self, face: usize, mip: usize) -> Option<&Level> {
        if mip == 0 { self.faces.get(face) } else { self.mips.get(face)?.get(mip - 1) }
    }

    fn level_mut(&mut self, face: usize, mip: usize) -> Option<&mut Level> {
        if mip == 0 { self.faces.get_mut(face) } else { self.mips.get_mut(face)?.get_mut(mip - 1) }
    }

    /// Integer texture coordinates, array layer or cube face, and mip level.
    pub fn load(&self, c: [i32; 3]) -> [u32; 4] { self.load_level(c, 0) }

    fn load_level(&self, c: [i32; 3], mip: usize) -> [u32; 4] {
        let face = if self.target == TEXTURE_CUBE_MAP || self.layered() { c[2] as usize } else { 0 };
        let Some(l) = self.level(face, mip) else { return [0; 4] };
        if c[0] < 0 || c[1] < 0 || c[0] >= l.width as i32 || c[1] >= l.height as i32 { return [0; 4]; }
        l.bits(c[0], c[1])
    }

    fn wrap(mode: u32, i: i32, n: i32) -> i32 {
        match mode {
            CLAMP_TO_EDGE => i.clamp(0, n - 1),
            MIRRORED_REPEAT => {
                let p = i.rem_euclid(2 * n);
                if p < n { p } else { 2 * n - 1 - p }
            }
            _ => i.rem_euclid(n),
        }
    }

    /// Level `l` at (s, t) with `filter`; `clamp` overrides the wrap modes (cube faces).
    fn sample_level(&self, l: &Level, s: f32, t: f32, filter: u32, clamp: bool) -> [f32; 4] {
        let (w, h) = (l.width as i32, l.height as i32);
        let (wrap_s, wrap_t) = if clamp { (CLAMP_TO_EDGE, CLAMP_TO_EDGE) } else { (self.wrap_s, self.wrap_t) };
        if filter == NEAREST {
            let x = Self::wrap(wrap_s, libm::floorf(s * w as f32) as i32, w);
            let y = Self::wrap(wrap_t, libm::floorf(t * h as f32) as i32, h);
            return Self::fetch(l, x, y);
        }
        let (u, v) = (s * w as f32 - 0.5, t * h as f32 - 0.5);
        let (x0, y0) = (libm::floorf(u), libm::floorf(v));
        let (fx, fy) = (u - x0, v - y0);
        let (x0, y0) = (x0 as i32, y0 as i32);
        let (xa, xb) = (Self::wrap(wrap_s, x0, w), Self::wrap(wrap_s, x0 + 1, w));
        let (ya, yb) = (Self::wrap(wrap_t, y0, h), Self::wrap(wrap_t, y0 + 1, h));
        let (a, b, c, d) = (Self::fetch(l, xa, ya), Self::fetch(l, xb, ya), Self::fetch(l, xa, yb), Self::fetch(l, xb, yb));
        let mut o = [0f32; 4];
        for i in 0..4 {
            let top = a[i] + (b[i] - a[i]) * fx;
            let bot = c[i] + (d[i] - c[i]) * fx;
            o[i] = top + (bot - top) * fy;
        }
        o
    }

    /// The level of detail: log2 of texels per pixel at level 0 (minified above 0).
    fn lambda(&self, lod: &exec::Lod) -> f32 {
        if let Some(e) = lod.exact { return e; }
        let base = match (lod.grad, self.faces.first()) {
            (Some([a, b, c, d]), Some(l)) => {
                let (w, h) = (l.width as f32, l.height as f32);
                let rho2 = ((a * w) * (a * w) + (b * h) * (b * h)).max((c * w) * (c * w) + (d * h) * (d * h));
                // No footprint at all (constant coordinates) magnifies whatever the bias.
                if rho2 == 0.0 { return f32::NEG_INFINITY; }
                if rho2.is_finite() { 0.5 * libm::log2f(rho2) } else { 0.0 }
            }
            _ => 0.0,
        };
        base + lod.bias
    }

    /// The filter within a level at `lambda`, and how levels are chosen: None (level 0
    /// only), Some(false) the nearest level, Some(true) between the two nearest.
    fn filters(&self, lambda: f32) -> (u32, Option<bool>) {
        if lambda <= 0.0 { return (self.mag_filter, None); }
        match self.min_filter {
            NEAREST => (NEAREST, None),
            NEAREST_MIPMAP_NEAREST => (NEAREST, Some(false)),
            LINEAR_MIPMAP_NEAREST => (LINEAR, Some(false)),
            NEAREST_MIPMAP_LINEAR => (NEAREST, Some(true)),
            LINEAR_MIPMAP_LINEAR => (LINEAR, Some(true)),
            _ => (LINEAR, None),
        }
    }

    /// Face `face` filtered at `lambda` through its mip levels.
    fn sample_face(&self, face: usize, s: f32, t: f32, lambda: f32, clamp: bool) -> [f32; 4] {
        let l0 = &self.faces[face];
        let (filter, mip) = self.filters(lambda);
        let levels: &[Level] = self.mips.get(face).map_or(&[], |m| m);
        let max = levels.iter().take_while(|l| l.width > 0 && l.height > 0 && l.class == l0.class).count();
        let level = |i: usize| if i == 0 { l0 } else { &levels[i - 1] };
        match mip {
            Some(_) if max == 0 => self.sample_level(l0, s, t, filter, clamp),
            Some(false) => self.sample_level(level((libm::floorf(lambda + 0.5) as usize).min(max)), s, t, filter, clamp),
            Some(true) => {
                let lo = libm::floorf(lambda);
                let i = lo as usize;
                if i >= max { return self.sample_level(level(max), s, t, filter, clamp); }
                let f = lambda - lo;
                let (a, b) = (self.sample_level(level(i), s, t, filter, clamp), self.sample_level(level(i + 1), s, t, filter, clamp));
                [0, 1, 2, 3].map(|k| a[k] + (b[k] - a[k]) * f)
            }
            None => self.sample_level(l0, s, t, filter, clamp),
        }
    }

    pub fn sample(&self, c: [f32; 4], depth_ref: Option<f32>, lod: &exec::Lod) -> [f32; 4] {
        if !self.complete() { return [0.0, 0.0, 0.0, 1.0]; }
        let lambda = self.lambda(lod);
        let px = if self.target == TEXTURE_CUBE_MAP {
            let (x, y, z) = (c[0], c[1], c[2]);
            let (ax, ay, az) = (libm::fabsf(x), libm::fabsf(y), libm::fabsf(z));
            let (face, sc, tc, ma) = if ax >= ay && ax >= az {
                if x > 0.0 { (0, -z, -y, ax) } else { (1, z, -y, ax) }
            } else if ay >= az {
                if y > 0.0 { (2, x, z, ay) } else { (3, x, -z, ay) }
            } else if z > 0.0 { (4, x, -y, az) } else { (5, -x, -y, az) };
            let ma = if ma == 0.0 { 1.0 } else { ma };
            // Cube lookups take no screen derivatives: a level only when asked for.
            self.sample_face(face, (sc / ma + 1.0) * 0.5, (tc / ma + 1.0) * 0.5, lod.exact.unwrap_or(lod.bias), true)
        } else if self.target == TEXTURE_2D_ARRAY {
            let layer = (libm::floorf(c[2] + 0.5).max(0.0) as usize).min(self.faces.len() - 1);
            self.sample_level(&self.faces[layer], c[0], c[1], self.filters(lambda).0, false)
        } else if self.target == TEXTURE_3D {
            // Between the two nearest slices.
            let n = self.faces.len();
            let r = c[2] * n as f32 - 0.5;
            let z0 = libm::floorf(r);
            let f = if self.mag_filter == NEAREST { 0.0 } else { r - z0 };
            let wrap = |z: i32| Self::wrap(self.wrap_s, z, n as i32) as usize;
            let z0 = if self.mag_filter == NEAREST { libm::floorf(c[2] * n as f32) as i32 } else { z0 as i32 };
            let filter = self.filters(lambda).0;
            let a = self.sample_level(&self.faces[wrap(z0)], c[0], c[1], filter, false);
            if f == 0.0 { a } else {
                let b = self.sample_level(&self.faces[wrap(z0 + 1)], c[0], c[1], filter, false);
                [0, 1, 2, 3].map(|i| a[i] + (b[i] - a[i]) * f)
            }
        } else {
            self.sample_face(0, c[0], c[1], lambda, false)
        };
        match depth_ref {
            Some(r) => { let v = if r <= px[0] { 1.0 } else { 0.0 }; [v, v, v, 1.0] }
            None => px,
        }
    }
}

/// A shader object: its stage, source and last compile result.
pub struct ShaderObj {
    pub stage: Stage,
    pub source: String,
    pub compiled: Option<Shader>,
}

impl ShaderObj {
    fn checked_for_link<'a>(&'a self, temporary: &'a mut Option<Shader>) -> &'a Shader {
        match &self.compiled {
            Some(shader) if shader.source == self.source => shader,
            _ => temporary.insert(Shader::compile(self.stage, &self.source)),
        }
    }
}

#[derive(Default)]
pub struct ProgramObj {
    pub shaders: Vec<u32>,
    pub bindings: BTreeMap<String, u32>,
    pub linked: Option<Program>,
    pub log: String,
    /// Uniform locations handed out: uniform index and element.
    pub locations: Vec<(usize, u32)>,
}

/// A WebGL drawing buffer and its state.
pub struct Context {
    #[cfg(feature = "native-shaders")]
    native_counts: [core::sync::atomic::AtomicU64; 2],
    pub width: u32,
    pub height: u32,
    pub color: Vec<u32>,
    pub depth: Vec<f32>,
    pub buffers: BTreeMap<u32, Vec<u8>>,
    pub textures: BTreeMap<u32, Texture>,
    pub shaders: BTreeMap<u32, ShaderObj>,
    pub programs: BTreeMap<u32, ProgramObj>,
    pub vaos: BTreeMap<u32, Vao>,
    pub default_vao: Vao,
    pub vao: u32,
    pub current: u32,
    pub array_buffer: u32,
    pub generic: [[f32; 4]; MAX_ATTRIBS],
    /// Each unit's bindings: 2D, cube map, 3D, 2D array.
    pub units: [[u32; 4]; MAX_UNITS],
    pub active_unit: usize,
    pub fixed: Fixed,
    pub scissor_box: [i32; 4],
    pub scissor_test: bool,
    pub polygon_offset: [f32; 2],
    pub polygon_offset_fill: bool,
    pub clear_color: [f32; 4],
    pub clear_depth: f32,
    pub unpack_alignment: u32,
    pub flip_y: bool,
    pub premultiply: bool,
    pub error: u32,
    /// Bumped by every draw or clear, so the page knows to show the new frame.
    pub frame: u64,
    pub framebuffers: BTreeMap<u32, Framebuffer>,
    /// Renderbuffers: their size (storage is allocated in the framebuffer using one).
    pub renderbuffers: BTreeMap<u32, (u32, u32)>,
    pub renderbuffer: u32,
    /// The bound framebuffer; 0 is the canvas.
    pub fb: u32,
    /// The canvas's own size, colour and depth while a framebuffer is drawn into.
    canvas: Option<(u32, u32, Vec<u32>, Vec<f32>)>,
}

/// A framebuffer object: draws land in its colour texture (level 0 of a 2D texture or
/// cube face) and its own depth buffer.
#[derive(Default, Clone)]
pub struct Framebuffer {
    /// Texture and face (0 for 2D, 0..6 for cube faces).
    pub color: Option<(u32, usize)>,
    /// WebGPU attachment texel (0, 0) addresses the top row.
    pub top_left: bool,
    pub mip: usize,
    /// A colour renderbuffer, used when there is no colour texture.
    pub color_rb: Option<u32>,
    pub depth: Vec<f32>,
    /// Pixels of a colour renderbuffer.
    pub rb_pixels: Vec<u32>,
}

fn flip_color_rows(pixels: &mut [u32], width: usize) {
    let height = pixels.len() / width;
    for y in 0..height / 2 {
        let (head, tail) = pixels.split_at_mut((height - 1 - y) * width);
        head[y * width..(y + 1) * width].swap_with_slice(&mut tail[..width]);
    }
}

impl Context {
    pub fn new(width: u32, height: u32) -> Self {
        let (w, h) = (width.clamp(1, MAX_SIZE), height.clamp(1, MAX_SIZE));
        Context {
            #[cfg(feature = "native-shaders")]
            native_counts: Default::default(),
            width: w, height: h, color: vec![0; (w * h) as usize], depth: vec![1.0; (w * h) as usize],
            buffers: BTreeMap::new(), textures: BTreeMap::new(), shaders: BTreeMap::new(), programs: BTreeMap::new(),
            vaos: BTreeMap::new(), default_vao: Vao::default(), vao: 0, current: 0, array_buffer: 0,
            generic: [[0.0, 0.0, 0.0, 1.0]; MAX_ATTRIBS], units: [[0; 4]; MAX_UNITS], active_unit: 0,
            fixed: Fixed {
                viewport: [0, 0, w as i32, h as i32], scissor: None, depth_test: false, depth_func: rg::LESS, depth_mask: true,
                depth_range: [0.0, 1.0], blend: false, blend_src: [rg::ONE; 2], blend_dst: [rg::ZERO; 2], blend_eq: [rg::FUNC_ADD; 2],
                blend_color: [0.0; 4], color_mask: [true; 4], cull: false, cull_face: rg::BACK, front_ccw: true, polygon_offset: None, zero_one: false, flat: [0; 4],
            },
            scissor_box: [0, 0, w as i32, h as i32], scissor_test: false, polygon_offset: [0.0; 2], polygon_offset_fill: false,
            clear_color: [0.0; 4], clear_depth: 1.0, unpack_alignment: 4, flip_y: false, premultiply: false, error: NO_ERROR, frame: 0,
            framebuffers: BTreeMap::new(), renderbuffers: BTreeMap::new(), renderbuffer: 0, fb: 0, canvas: None,
        }
    }

    /// Counts accumulated over completed draws (including every raster band) since the last read.
    #[cfg(feature = "native-shaders")]
    pub fn take_native_counts(&mut self) -> (u64, u64) {
        let [blocks, steps] = &mut self.native_counts;
        (core::mem::take(blocks.get_mut()), core::mem::take(steps.get_mut()))
    }

    #[cfg(feature = "native-shaders")]
    fn record_native(&self, wide: Option<&exec::WideMachine>) {
        if let Some((blocks, steps)) = wide.map(exec::WideMachine::native_counts).filter(|v| v.0 != 0) {
            use core::sync::atomic::Ordering;
            self.native_counts[0].fetch_add(blocks, Ordering::Relaxed);
            self.native_counts[1].fetch_add(steps, Ordering::Relaxed);
        }
    }

    fn err(&mut self, e: u32) { if self.error == NO_ERROR { self.error = e; } }

    pub fn get_error(&mut self) -> u32 { core::mem::replace(&mut self.error, NO_ERROR) }

    /// Resizes (and clears) the drawing buffer, as setting canvas.width/height does.
    pub fn resize(&mut self, width: u32, height: u32) {
        let (w, h) = (width.clamp(1, MAX_SIZE), height.clamp(1, MAX_SIZE));
        if let Some(c) = self.canvas.as_mut() {
            *c = (w, h, vec![0; (w * h) as usize], vec![1.0; (w * h) as usize]);
            self.frame += 1;
            return;
        }
        self.width = w;
        self.height = h;
        self.color = vec![0; (w * h) as usize];
        self.depth = vec![1.0; (w * h) as usize];
        self.frame += 1;
    }

    fn vao_mut(&mut self) -> &mut Vao {
        if self.vao == 0 { &mut self.default_vao } else { self.vaos.entry(self.vao).or_default() }
    }
    fn vao_ref(&self) -> &Vao { if self.vao == 0 { &self.default_vao } else { self.vaos.get(&self.vao).unwrap_or(&self.default_vao) } }

    // ---- State ----
    pub fn enable(&mut self, cap: u32, on: bool) {
        match cap {
            CULL_FACE => self.fixed.cull = on,
            BLEND => self.fixed.blend = on,
            DEPTH_TEST => self.fixed.depth_test = on,
            SCISSOR_TEST => self.scissor_test = on,
            POLYGON_OFFSET_FILL => self.polygon_offset_fill = on,
            _ => {}
        }
    }
    pub fn is_enabled(&self, cap: u32) -> bool {
        match cap {
            CULL_FACE => self.fixed.cull,
            BLEND => self.fixed.blend,
            DEPTH_TEST => self.fixed.depth_test,
            SCISSOR_TEST => self.scissor_test,
            POLYGON_OFFSET_FILL => self.polygon_offset_fill,
            _ => false,
        }
    }
    pub fn viewport(&mut self, x: i32, y: i32, w: i32, h: i32) { self.fixed.viewport = [x, y, w.max(0), h.max(0)]; }
    pub fn scissor(&mut self, x: i32, y: i32, w: i32, h: i32) { self.scissor_box = [x, y, w.max(0), h.max(0)]; }
    pub fn depth_func(&mut self, f: u32) { self.fixed.depth_func = f; }
    pub fn depth_mask(&mut self, m: bool) { self.fixed.depth_mask = m; }
    pub fn depth_range(&mut self, n: f32, f: f32) { self.fixed.depth_range = [n.clamp(0.0, 1.0), f.clamp(0.0, 1.0)]; }
    pub fn color_mask(&mut self, r: bool, g: bool, b: bool, a: bool) { self.fixed.color_mask = [r, g, b, a]; }
    pub fn cull_face(&mut self, m: u32) { self.fixed.cull_face = m; }
    pub fn front_face(&mut self, m: u32) { self.fixed.front_ccw = m != CW; }
    pub fn blend_func(&mut self, src_rgb: u32, dst_rgb: u32, src_a: u32, dst_a: u32) {
        self.fixed.blend_src = [src_rgb, src_a];
        self.fixed.blend_dst = [dst_rgb, dst_a];
    }
    pub fn blend_equation(&mut self, rgb: u32, a: u32) { self.fixed.blend_eq = [rgb, a]; }
    pub fn blend_color(&mut self, c: [f32; 4]) { self.fixed.blend_color = c; }
    pub fn polygon_offset(&mut self, factor: f32, units: f32) { self.polygon_offset = [factor, units]; }
    pub fn clear_color(&mut self, c: [f32; 4]) { self.clear_color = c; }
    pub fn clear_depth(&mut self, d: f32) { self.clear_depth = d.clamp(0.0, 1.0); }
    pub fn pixel_store(&mut self, pname: u32, v: i32) {
        match pname {
            UNPACK_ALIGNMENT => self.unpack_alignment = (v as u32).clamp(1, 8),
            UNPACK_FLIP_Y_WEBGL => self.flip_y = v != 0,
            UNPACK_PREMULTIPLY_ALPHA_WEBGL => self.premultiply = v != 0,
            _ => {}
        }
    }

    pub fn clear(&mut self, mask: u32) {
        let (x0, y0, x1, y1) = self.clip_rect();
        if mask & COLOR_BUFFER_BIT != 0 {
            let c = raster::pack(self.clear_color);
            let cm = self.fixed.color_mask;
            let mut m = 0u32;
            for ch in 0..4 { if cm[ch] { m |= 0xFF << (ch * 8); } }
            for y in y0..y1 { for x in x0..x1 {
                let i = (y as u32 * self.width + x as u32) as usize;
                self.color[i] = (c & m) | (self.color[i] & !m);
            } }
        }
        if mask & DEPTH_BUFFER_BIT != 0 && self.fixed.depth_mask {
            for y in y0..y1 { for x in x0..x1 { self.depth[(y as u32 * self.width + x as u32) as usize] = self.clear_depth; } }
        }
        self.frame += 1;
    }

    fn clip_rect(&self) -> (i32, i32, i32, i32) {
        let (mut x0, mut y0, mut x1, mut y1) = (0, 0, self.width as i32, self.height as i32);
        if self.scissor_test {
            let s = self.scissor_box;
            x0 = x0.max(s[0]); y0 = y0.max(s[1]); x1 = x1.min(s[0] + s[2]); y1 = y1.min(s[1] + s[3]);
        }
        (x0, y0, x1.max(x0), y1.max(y0))
    }

    // ---- Buffers ----
    pub fn bind_buffer(&mut self, target: u32, id: u32) {
        match target {
            ARRAY_BUFFER => self.array_buffer = id,
            ELEMENT_ARRAY_BUFFER => self.vao_mut().element = id,
            _ => self.err(INVALID_ENUM),
        }
        if id != 0 { self.buffers.entry(id).or_default(); }
    }
    fn bound(&self, target: u32) -> u32 { if target == ELEMENT_ARRAY_BUFFER { self.vao_ref().element } else { self.array_buffer } }
    pub fn buffer_data(&mut self, target: u32, data: &[u8]) {
        let id = self.bound(target);
        if id == 0 { return self.err(INVALID_OPERATION); }
        self.buffers.insert(id, data.to_vec());
    }
    pub fn buffer_sub_data(&mut self, target: u32, offset: usize, data: &[u8]) {
        let id = self.bound(target);
        match self.buffers.get_mut(&id) {
            Some(b) if offset + data.len() <= b.len() => b[offset..offset + data.len()].copy_from_slice(data),
            _ => self.err(INVALID_VALUE),
        }
    }
    pub fn delete_buffer(&mut self, id: u32) { self.buffers.remove(&id); }

    // ---- Vertex arrays ----
    pub fn bind_vertex_array(&mut self, id: u32) { self.vao = id; if id != 0 { self.vaos.entry(id).or_default(); } }
    pub fn delete_vertex_array(&mut self, id: u32) { self.vaos.remove(&id); if self.vao == id { self.vao = 0; } }
    pub fn enable_attrib(&mut self, i: u32, on: bool) {
        if (i as usize) < MAX_ATTRIBS { self.vao_mut().attribs[i as usize].enabled = on; } else { self.err(INVALID_VALUE); }
    }
    #[allow(clippy::too_many_arguments)]
    pub fn attrib_pointer(&mut self, i: u32, size: u32, ty: u32, normalized: bool, stride: u32, offset: u32) {
        if i as usize >= MAX_ATTRIBS { return self.err(INVALID_VALUE); }
        let buffer = self.array_buffer;
        let a = &mut self.vao_mut().attribs[i as usize];
        *a = Attrib { enabled: a.enabled, buffer, size: size.clamp(1, 4), ty, normalized, stride, offset, divisor: a.divisor, integer: false };
    }
    /// An integer attribute: components keep their integer values.
    pub fn attrib_ipointer(&mut self, i: u32, size: u32, ty: u32, stride: u32, offset: u32) {
        self.attrib_pointer(i, size, ty, false, stride, offset);
        if (i as usize) < MAX_ATTRIBS { self.vao_mut().attribs[i as usize].integer = true; }
    }
    pub fn attrib_divisor(&mut self, i: u32, d: u32) { if (i as usize) < MAX_ATTRIBS { self.vao_mut().attribs[i as usize].divisor = d; } }
    pub fn vertex_attrib(&mut self, i: u32, v: [f32; 4]) { if (i as usize) < MAX_ATTRIBS { self.generic[i as usize] = v; } }

    // ---- Textures ----
    pub fn active_texture(&mut self, unit: u32) {
        let u = unit.wrapping_sub(TEXTURE0) as usize;
        if u < MAX_UNITS { self.active_unit = u; } else { self.err(INVALID_ENUM); }
    }
    pub fn bind_texture(&mut self, target: u32, id: u32) {
        let Some(slot) = unit_slot(target) else { return self.err(INVALID_ENUM) };
        if id != 0 {
            let t = self.textures.entry(id).or_insert_with(|| Texture::new(target));
            if t.target != target { return self.err(INVALID_OPERATION); }
        }
        self.units[self.active_unit][slot] = id;
    }
    pub fn delete_texture(&mut self, id: u32) {
        self.textures.remove(&id);
        for u in self.units.iter_mut() { for s in u.iter_mut() { if *s == id { *s = 0; } } }
    }
    fn bound_texture(&mut self, target: u32) -> Option<(&mut Texture, usize)> {
        let (slot, face) = match unit_slot(target) { Some(s) => (s, 0), None => {
            let f = target.wrapping_sub(TEXTURE_CUBE_MAP_POSITIVE_X);
            if f < 6 { (1, f as usize) } else { return None }
        } };
        let id = self.units[self.active_unit][slot];
        self.textures.get_mut(&id).map(|t| (t, face))
    }
    pub fn tex_parameter(&mut self, target: u32, pname: u32, v: u32) {
        let Some((t, _)) = self.bound_texture(target) else { return self.err(INVALID_OPERATION) };
        match pname {
            TEXTURE_MIN_FILTER => t.min_filter = v,
            TEXTURE_MAG_FILTER => t.mag_filter = v,
            TEXTURE_WRAP_S => t.wrap_s = v,
            TEXTURE_WRAP_T => t.wrap_t = v,
            _ => {}
        }
    }

    /// Converts client pixels in `format`/`ty` to RGBA8 rows, honouring the unpack state.
    pub fn convert(&self, width: u32, height: u32, format: u32, ty: u32, data: &[u8]) -> Option<Vec<u32>> {
        let comps = match format { RGBA | RGBA_INTEGER => 4, RGB | RGB_INTEGER => 3, LUMINANCE_ALPHA | RG | RG_INTEGER => 2, _ => 1 };
        let size = match ty { FLOAT | INT | UNSIGNED_INT => 4, HALF_FLOAT | HALF_FLOAT_OES | SHORT | UNSIGNED_SHORT => 2, _ => 1 };
        let bpp = match ty { UNSIGNED_SHORT_5_6_5 | UNSIGNED_SHORT_4_4_4_4 | UNSIGNED_SHORT_5_5_5_1 => 2, _ => size * comps };
        let row = width as usize * bpp;
        let align = self.unpack_alignment as usize;
        let stride = row.div_ceil(align) * align;
        if height > 0 && data.len() < stride * (height as usize - 1) + row { return None; }
        let mut out = vec![0u32; (width * height) as usize];
        for y in 0..height as usize {
            let src_y = if self.flip_y { height as usize - 1 - y } else { y };
            let r = &data[src_y * stride..src_y * stride + row];
            for x in 0..width as usize {
                let mut c: [f32; 4];
                let comp = |i: usize| -> f32 {
                    match ty {
                        FLOAT => f32::from_le_bytes([r[x * bpp + i * 4], r[x * bpp + i * 4 + 1], r[x * bpp + i * 4 + 2], r[x * bpp + i * 4 + 3]]),
                        HALF_FLOAT | HALF_FLOAT_OES => half(u16::from_le_bytes([r[x * bpp + i * 2], r[x * bpp + i * 2 + 1]])),
                        _ => r[x * bpp + i * size] as f32 / 255.0,
                    }
                };
                match ty {
                    UNSIGNED_SHORT_5_6_5 | UNSIGNED_SHORT_4_4_4_4 | UNSIGNED_SHORT_5_5_5_1 => {
                        let v = u16::from_le_bytes([r[x * 2], r[x * 2 + 1]]) as u32;
                        c = match ty {
                            UNSIGNED_SHORT_5_6_5 => [(v >> 11) as f32 / 31.0, ((v >> 5) & 63) as f32 / 63.0, (v & 31) as f32 / 31.0, 1.0],
                            UNSIGNED_SHORT_4_4_4_4 => [(v >> 12) as f32 / 15.0, ((v >> 8) & 15) as f32 / 15.0, ((v >> 4) & 15) as f32 / 15.0, (v & 15) as f32 / 15.0],
                            _ => [(v >> 11) as f32 / 31.0, ((v >> 6) & 31) as f32 / 31.0, ((v >> 1) & 31) as f32 / 31.0, (v & 1) as f32],
                        };
                    }
                    _ => match format {
                        RGBA | RGBA_INTEGER => c = [comp(0), comp(1), comp(2), comp(3)],
                        RGB | RGB_INTEGER => c = [comp(0), comp(1), comp(2), 1.0],
                        LUMINANCE => { let l = comp(0); c = [l, l, l, 1.0]; }
                        LUMINANCE_ALPHA => { let l = comp(0); c = [l, l, l, comp(1)]; }
                        ALPHA => c = [0.0, 0.0, 0.0, comp(0)],
                        RG | RG_INTEGER => c = [comp(0), comp(1), 0.0, 1.0],
                        _ => c = [comp(0), 0.0, 0.0, 1.0],
                    },
                }
                if self.premultiply { for i in 0..3 { c[i] *= c[3]; } }
                out[y * width as usize + x] = raster::pack(c);
            }
        }
        Some(out)
    }

    /// texImage2D with client data (`None` allocates zeroed storage), at any mip level.
    #[allow(clippy::too_many_arguments)]
    pub fn tex_image(&mut self, target: u32, level: i32, width: u32, height: u32, format: u32, ty: u32, data: Option<&[u8]>) {
        if !(0..MAX_LEVELS as i32).contains(&level) { return self.err(INVALID_VALUE); }
        if width > MAX_SIZE || height > MAX_SIZE { return self.err(INVALID_VALUE); }
        let class = Class::of(format, ty);
        if class != Class::Norm {
            let raw = match data {
                Some(d) => match self.convert_raw(width, height, format, ty, class, d) { Some(r) => r, None => return self.err(INVALID_OPERATION) },
                None => vec![0; 4 * (width * height) as usize],
            };
            return self.store_level(target, level as usize, Level { width, height, px: Vec::new(), class, raw });
        }
        let px = match data {
            Some(d) => match self.convert(width, height, format, ty, d) { Some(p) => p, None => return self.err(INVALID_OPERATION) },
            None => vec![0; (width * height) as usize],
        };
        self.store_level(target, level as usize, Level { width, height, px, ..Level::default() });
    }

    /// Puts `l` at mip `level` of the bound texture's face. A new level 0 drops the
    /// levels made from the old one.
    fn store_level(&mut self, target: u32, level: usize, l: Level) {
        let Some((t, face)) = self.bound_texture(target) else { return self.err(INVALID_OPERATION) };
        if face >= t.faces.len() { return self.err(INVALID_ENUM); }
        if level == 0 {
            t.faces[face] = l;
            if let Some(m) = t.mips.get_mut(face) { m.clear(); }
            return;
        }
        if t.mips.len() < t.faces.len() { t.mips.resize(t.faces.len(), Vec::new()); }
        let m = &mut t.mips[face];
        if m.len() < level { m.resize(level, Level::default()); }
        m[level - 1] = l;
    }

    /// generateMipmap: every level down to 1x1, each texel the mean of four above it.
    pub fn generate_mipmap(&mut self, target: u32) {
        let Some((t, _)) = self.bound_texture(target) else { return self.err(INVALID_OPERATION) };
        if t.layered() || !t.complete() { return self.err(INVALID_OPERATION); }
        t.mips = t.faces.iter().map(|base| {
            let mut chain: Vec<Level> = Vec::new();
            if !matches!(base.class, Class::Norm | Class::Float) { return chain; }
            while chain.len() + 1 < MAX_LEVELS {
                let src = chain.last().unwrap_or(base);
                if src.width <= 1 && src.height <= 1 { break; }
                chain.push(src.halved());
            }
            chain
        }).collect();
    }

    /// Client texels of a float or integer texture, four lanes each (missing ones 0, alpha 1).
    #[allow(clippy::too_many_arguments)]
    fn convert_raw(&self, width: u32, height: u32, format: u32, ty: u32, class: Class, data: &[u8]) -> Option<Vec<u32>> {
        let comps = match format { RGBA | RGBA_INTEGER => 4, RGB | RGB_INTEGER => 3, RG | RG_INTEGER | LUMINANCE_ALPHA => 2, _ => 1 };
        let size = match ty { FLOAT | INT | UNSIGNED_INT => 4, HALF_FLOAT | HALF_FLOAT_OES | SHORT | UNSIGNED_SHORT => 2, _ => 1 };
        let bpp = comps * size;
        let row = width as usize * bpp;
        let align = self.unpack_alignment as usize;
        let stride = row.div_ceil(align) * align;
        if height > 0 && data.len() < stride * (height as usize - 1) + row { return None; }
        let one = if class == Class::Float { 1.0f32.to_bits() } else { 1 };
        let mut out = vec![0u32; 4 * (width * height) as usize];
        for y in 0..height as usize {
            let src_y = if self.flip_y { height as usize - 1 - y } else { y };
            let r = &data[src_y * stride..src_y * stride + row];
            for x in 0..width as usize {
                let o = 4 * (y * width as usize + x);
                out[o + 3] = one;
                for k in 0..comps {
                    let b = &r[x * bpp + k * size..];
                    out[o + k] = match ty {
                        FLOAT | INT | UNSIGNED_INT => u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
                        HALF_FLOAT | HALF_FLOAT_OES => half(u16::from_le_bytes([b[0], b[1]])).to_bits(),
                        SHORT => i16::from_le_bytes([b[0], b[1]]) as i32 as u32,
                        UNSIGNED_SHORT => u16::from_le_bytes([b[0], b[1]]) as u32,
                        BYTE => b[0] as i8 as i32 as u32,
                        _ => b[0] as u32,
                    };
                }
                if format == LUMINANCE_ALPHA { out[o + 3] = out[o + 1]; out[o + 1] = out[o]; out[o + 2] = out[o]; }
                if format == LUMINANCE { out[o + 1] = out[o]; out[o + 2] = out[o]; }
            }
        }
        Some(out)
    }

    /// texImage2D from RGBA8 pixels already decoded (pictures, other canvases), top row
    /// first as images are; flip-y and premultiply apply.
    pub fn tex_image_rgba(&mut self, target: u32, width: u32, height: u32, px: Vec<u32>) {
        self.store_level(target, 0, Level { width, height, px, ..Level::default() });
    }

    /// Uploads a decoded picture (0xAARRGGBB, top row first, not premultiplied).
    pub fn tex_image_argb(&mut self, target: u32, width: u32, height: u32, argb: &[u32]) {
        let mut px = vec![0u32; (width * height) as usize];
        for y in 0..height as usize {
            // DOM pictures upload top row first unless UNPACK_FLIP_Y_WEBGL.
            let src_y = if self.flip_y { height as usize - 1 - y } else { y };
            for x in 0..width as usize {
                let p = argb[src_y * width as usize + x];
                let (a, r, g, b) = (p >> 24, (p >> 16) & 0xFF, (p >> 8) & 0xFF, p & 0xFF);
                let (r, g, b) = if self.premultiply { (r * a / 255, g * a / 255, b * a / 255) } else { (r, g, b) };
                px[y * width as usize + x] = r | g << 8 | b << 16 | a << 24;
            }
        }
        self.tex_image_rgba(target, width, height, px);
    }

    /// Uploads a picture whose pixels arrived late into texture `tex`, with the unpack
    /// state of the moment it was asked for; bindings and unpack state are kept.
    #[allow(clippy::too_many_arguments)]
    pub fn upload_picture(&mut self, target: u32, tex: u32, width: u32, height: u32, argb: &[u32], flip_y: bool, premultiply: bool) {
        if !self.textures.contains_key(&tex) || argb.len() < (width * height) as usize { return; }
        let slot = if target == TEXTURE_2D { 0 } else { 1 };
        let saved = (self.units[self.active_unit][slot], self.flip_y, self.premultiply);
        self.units[self.active_unit][slot] = tex;
        self.flip_y = flip_y;
        self.premultiply = premultiply;
        self.tex_image_argb(target, width, height, argb);
        self.units[self.active_unit][slot] = saved.0;
        self.flip_y = saved.1;
        self.premultiply = saved.2;
    }

    #[allow(clippy::too_many_arguments)]
    pub fn tex_sub_image(&mut self, target: u32, level: i32, x: u32, y: u32, width: u32, height: u32, format: u32, ty: u32, data: &[u8]) {
        if !(0..MAX_LEVELS as i32).contains(&level) { return self.err(INVALID_VALUE); }
        let Some((_, face)) = self.bound_texture(target) else { return self.err(INVALID_OPERATION) };
        self.sub_image(target, face, level as usize, x, y, width, height, format, ty, data);
    }

    /// Writes client texels into level `face` (cube face or layer) of the bound texture.
    #[allow(clippy::too_many_arguments)]
    fn sub_image(&mut self, target: u32, face: usize, level: usize, x: u32, y: u32, width: u32, height: u32, format: u32, ty: u32, data: &[u8]) {
        let class = match self.bound_texture(target).and_then(|(t, _)| t.level(face, level)) { Some(l) => l.class, None => return self.err(INVALID_OPERATION) };
        let (raw, px) = if class != Class::Norm {
            match self.convert_raw(width, height, format, ty, class, data) { Some(r) => (r, Vec::new()), None => return self.err(INVALID_OPERATION) }
        } else {
            match self.convert(width, height, format, ty, data) { Some(p) => (Vec::new(), p), None => return self.err(INVALID_OPERATION) }
        };
        let Some((t, _)) = self.bound_texture(target) else { return };
        let Some(l) = t.level_mut(face, level) else { return };
        if x > l.width || width > l.width - x || y > l.height || height > l.height - y { return self.err(INVALID_VALUE); }
        for row in 0..height {
            if class != Class::Norm {
                let d = (4 * ((y + row) * l.width + x)) as usize;
                let s = (4 * row * width) as usize;
                l.raw[d..d + 4 * width as usize].copy_from_slice(&raw[s..s + 4 * width as usize]);
            } else {
                let d = ((y + row) * l.width + x) as usize;
                let s = (row * width) as usize;
                l.px[d..d + width as usize].copy_from_slice(&px[s..s + width as usize]);
            }
        }
    }

    /// texImage3D / texStorage3D: `depth` layers (2D arrays) or slices (3D), each a level.
    #[allow(clippy::too_many_arguments)]
    pub fn tex_image_3d(&mut self, target: u32, level: i32, width: u32, height: u32, depth: u32, format: u32, ty: u32, data: Option<&[u8]>) {
        if !(0..MAX_LEVELS as i32).contains(&level) { return self.err(INVALID_VALUE); }
        if !matches!(target, TEXTURE_3D | TEXTURE_2D_ARRAY) { return self.err(INVALID_ENUM); }
        if width > MAX_SIZE || height > MAX_SIZE || depth > MAX_SIZE || (width as u64 * height as u64 * depth as u64) > 1 << 26 { return self.err(INVALID_VALUE); }
        let class = Class::of(format, ty);
        let layer = self.image_bytes(width, height, format, ty);
        let mut faces = Vec::with_capacity(depth as usize);
        for z in 0..depth as usize {
            let part = data.map(|d| d.get(z * layer..(z + 1) * layer).unwrap_or(&[]));
            let l = match (class, part) {
                (Class::Norm, Some(p)) => match self.convert(width, height, format, ty, p) { Some(px) => Level { width, height, px, ..Level::default() }, None => return self.err(INVALID_OPERATION) },
                (Class::Norm, None) => Level { width, height, px: vec![0; (width * height) as usize], ..Level::default() },
                (_, Some(p)) => match self.convert_raw(width, height, format, ty, class, p) { Some(raw) => Level { width, height, class, raw, px: Vec::new() }, None => return self.err(INVALID_OPERATION) },
                (_, None) => Level { width, height, class, raw: vec![0; 4 * (width * height) as usize], px: Vec::new() },
            };
            faces.push(l);
        }
        let Some((t, _)) = self.bound_texture(target) else { return self.err(INVALID_OPERATION) };
        if level == 0 {
            t.faces = faces;
            t.mips.clear();
        } else {
            if depth as usize > t.faces.len() { return self.err(INVALID_VALUE); }
            t.mips.resize(t.faces.len(), Vec::new());
            for (layer, image) in faces.into_iter().enumerate() {
                let chain = &mut t.mips[layer];
                if chain.len() < level as usize { chain.resize(level as usize, Level::default()); }
                chain[level as usize - 1] = image;
            }
        }
    }

    /// texSubImage3D: a box of texels, `depth` layers from layer `z`.
    #[allow(clippy::too_many_arguments)]
    pub fn tex_sub_image_3d(&mut self, target: u32, level: i32, x: u32, y: u32, z: u32, width: u32, height: u32, depth: u32, format: u32, ty: u32, data: &[u8]) {
        if !(0..MAX_LEVELS as i32).contains(&level) { return self.err(INVALID_VALUE); }
        if !matches!(target, TEXTURE_3D | TEXTURE_2D_ARRAY) { return self.err(INVALID_ENUM); }
        let layer = self.image_bytes(width, height, format, ty);
        for i in 0..depth as usize {
            let Some(part) = data.get(i * layer..(i + 1) * layer) else { return self.err(INVALID_OPERATION) };
            self.sub_image(target, z as usize + i, level as usize, x, y, width, height, format, ty, part);
        }
    }

    /// Bytes of one client image, rows padded to the unpack alignment.
    fn image_bytes(&self, width: u32, height: u32, format: u32, ty: u32) -> usize {
        let comps = match format { RGBA | RGBA_INTEGER => 4, RGB | RGB_INTEGER => 3, LUMINANCE_ALPHA | RG | RG_INTEGER => 2, _ => 1 };
        let size = match ty { FLOAT | INT | UNSIGNED_INT => 4, HALF_FLOAT | HALF_FLOAT_OES | SHORT | UNSIGNED_SHORT => 2, _ => 1 };
        let bpp = match ty { UNSIGNED_SHORT_5_6_5 | UNSIGNED_SHORT_4_4_4_4 | UNSIGNED_SHORT_5_5_5_1 => 2, _ => size * comps };
        let row = width as usize * bpp;
        let align = self.unpack_alignment as usize;
        row.div_ceil(align) * align * height as usize
    }

    // ---- Shaders and programs ----
    pub fn create_shader(&mut self, id: u32, kind: u32) {
        let stage = if kind == VERTEX_SHADER { Stage::Vertex } else { Stage::Fragment };
        self.shaders.insert(id, ShaderObj { stage, source: String::new(), compiled: None });
    }
    pub fn shader_source(&mut self, id: u32, src: &str) {
        if let Some(s) = self.shaders.get_mut(&id) { s.source = src.into(); }
    }
    pub fn compile_shader(&mut self, id: u32) {
        if let Some(s) = self.shaders.get_mut(&id) { s.compiled = Some(Shader::compile(s.stage, &s.source)); }
    }
    pub fn shader_status(&self, id: u32) -> (bool, String) {
        match self.shaders.get(&id).and_then(|s| s.compiled.as_ref()) {
            Some(c) => (c.ok, c.log.clone()),
            None => (false, String::new()),
        }
    }
    pub fn create_program(&mut self, id: u32) { self.programs.insert(id, ProgramObj::default()); }
    pub fn delete_program(&mut self, id: u32) { self.programs.remove(&id); }
    pub fn delete_shader(&mut self, id: u32) { self.shaders.remove(&id); }
    pub fn attach_shader(&mut self, p: u32, s: u32) { if let Some(p) = self.programs.get_mut(&p) { if !p.shaders.contains(&s) { p.shaders.push(s); } } }
    pub fn bind_attrib_location(&mut self, p: u32, loc: u32, name: &str) {
        if let Some(p) = self.programs.get_mut(&p) { p.bindings.insert(name.into(), loc); }
    }
    pub fn link_program(&mut self, id: u32) {
        let Some(p) = self.programs.get(&id) else { return };
        let attached = |stage| p.shaders.iter().rev().filter_map(|id| self.shaders.get(id))
            .find(|shader| shader.stage == stage);
        let res = match (attached(Stage::Vertex), attached(Stage::Fragment)) {
            (Some(v), Some(f)) => Program::link(v.checked_for_link(&mut None), f.checked_for_link(&mut None), &p.bindings),
            _ => Err("ERROR: a program needs a vertex and a fragment shader".into()),
        };
        let p = self.programs.get_mut(&id).unwrap();
        p.locations.clear();
        match res {
            Ok(prog) => { p.linked = Some(prog); p.log.clear(); }
            Err(e) => { p.linked = None; p.log = e; }
        }
    }
    pub fn use_program(&mut self, id: u32) { self.current = id; }

    /// WebGPU: a render pipeline's program from WGSL modules, as program `id`.
    pub fn gpu_program(&mut self, id: u32, vs_code: &str, vs_entry: &str, fs_code: &str, fs_entry: &str) {
        let (linked, log) = match Program::from_wgsl(vs_code, vs_entry, fs_code, fs_entry) {
            Ok(p) => (Some(p), String::new()),
            Err(e) => (None, e),
        };
        self.programs.insert(id, ProgramObj { linked, log, ..Default::default() });
    }

    /// WebGPU: binds `size` bytes of buffer `buf` from `offset` to a buffer binding.
    pub fn gpu_bind_buffer(&mut self, prog: u32, group: u32, binding: u32, buf: u32, offset: usize, size: usize) {
        let bytes: Vec<u8> = match self.buffers.get(&buf) {
            Some(b) => { let end = offset.saturating_add(size).min(b.len()); b.get(offset.min(end)..end).unwrap_or(&[]).to_vec() }
            None => return,
        };
        if let Some(p) = self.programs.get_mut(&prog).and_then(|p| p.linked.as_mut()) { p.bind_buffer(group, binding, &bytes); }
    }

    /// WebGPU: a texture binding samples the texture bound to `unit`.
    pub fn gpu_bind_texture(&mut self, prog: u32, group: u32, binding: u32, unit: u32) {
        let Some(p) = self.programs.get_mut(&prog).and_then(|p| p.linked.as_mut()) else { return };
        let Some(b) = p.gpu.iter().find(|b| b.group == group && b.binding == binding) else { return };
        if let gpu::BindKind::Texture(i) = b.kind { p.samplers[i].units = alloc::vec![unit as i32]; }
    }

    /// WebGPU: a sampler binding sets the filters and wrapping of the textures it samples.
    pub fn gpu_bind_sampler(&mut self, prog: u32, group: u32, binding: u32, filters: [u32; 4]) {
        let Some(p) = self.programs.get(&prog).and_then(|p| p.linked.as_ref()) else { return };
        let Some(b) = p.gpu.iter().find(|b| b.group == group && b.binding == binding) else { return };
        let gpu::BindKind::Sampler(texs) = &b.kind else { return };
        let mut ids = Vec::new();
        for &i in texs {
            let s = &p.samplers[i];
            let unit = s.units.first().copied().unwrap_or(0).clamp(0, MAX_UNITS as i32 - 1) as usize;
            ids.push(self.units[unit][kind_slot(s.kind)]);
        }
        for id in ids {
            if let Some(t) = self.textures.get_mut(&id) {
                [t.min_filter, t.mag_filter, t.wrap_s, t.wrap_t] = filters;
            }
        }
    }
    pub fn program(&self, id: u32) -> Option<&Program> { self.programs.get(&id).and_then(|p| p.linked.as_ref()) }

    /// A uniform location (an index for this program), or `None`.
    pub fn uniform_location(&mut self, prog: u32, name: &str) -> Option<u32> {
        let p = self.programs.get_mut(&prog)?;
        let lp = p.linked.as_ref()?;
        let name = name.strip_suffix("[0]").filter(|n| lp.locate(n).is_some_and(|(u, _)| lp.uniforms[u].size > 1 || lp.uniforms[u].name.ends_with(']'))).unwrap_or(name);
        let loc = lp.locate(name)?;
        if let Some(i) = p.locations.iter().position(|l| *l == loc) { return Some(i as u32); }
        p.locations.push(loc);
        Some(p.locations.len() as u32 - 1)
    }

    /// Sets a uniform of the current program from float or integer values.
    pub fn uniform(&mut self, loc: u32, floats: Option<&[f32]>, ints: Option<&[i32]>) {
        let Some(p) = self.programs.get_mut(&self.current) else { return self.err(INVALID_OPERATION) };
        let Some(&(u, elem)) = p.locations.get(loc as usize) else { return };
        let Some(prog) = p.linked.as_mut() else { return };
        let kind = prog.uniforms[u].vs.or(prog.uniforms[u].fs).map(|s| s.kind);
        let bits: Vec<u32> = match (floats, ints, kind) {
            (Some(f), _, Some(exec::K::B)) => f.iter().map(|v| (*v != 0.0) as u32).collect(),
            (_, Some(i), Some(exec::K::B)) => i.iter().map(|v| (*v != 0) as u32).collect(),
            (Some(f), _, Some(exec::K::I | exec::K::U)) => f.iter().map(|v| *v as i32 as u32).collect(),
            (Some(f), _, _) => f.iter().map(|v| v.to_bits()).collect(),
            (_, Some(i), Some(exec::K::F)) => i.iter().map(|v| (*v as f32).to_bits()).collect(),
            (_, Some(i), _) => i.iter().map(|v| *v as u32).collect(),
            _ => return,
        };
        prog.set(u, elem, &bits);
    }

    // ---- Drawing ----
    fn fetch(&self, a: &Attrib, i: u32, out: &mut [u32], lanes: usize) {
        let Some(buf) = self.buffers.get(&a.buffer) else { return };
        let csize = match a.ty { BYTE | UNSIGNED_BYTE => 1, SHORT | UNSIGNED_SHORT | HALF_FLOAT | HALF_FLOAT_OES => 2, _ => 4 };
        let stride = if a.stride == 0 { a.size * csize } else { a.stride } as usize;
        let base = a.offset as usize + i as usize * stride;
        if a.integer {
            let mut v = [0u32, 0, 0, 1];
            for c in 0..a.size as usize {
                let o = base + c * csize as usize;
                if o + csize as usize > buf.len() { return; }
                let b = &buf[o..o + csize as usize];
                v[c] = match a.ty {
                    UNSIGNED_BYTE => b[0] as u32,
                    BYTE => b[0] as i8 as i32 as u32,
                    UNSIGNED_SHORT => u16::from_le_bytes([b[0], b[1]]) as u32,
                    SHORT => i16::from_le_bytes([b[0], b[1]]) as i32 as u32,
                    _ => u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
                };
            }
            for (j, o) in out.iter_mut().enumerate().take(lanes.min(4)) { *o = v[j]; }
            return;
        }
        let mut v = [0f32, 0.0, 0.0, 1.0];
        for c in 0..a.size as usize {
            let o = base + c * csize as usize;
            if o + csize as usize > buf.len() { return; }
            let b = &buf[o..o + csize as usize];
            v[c] = match a.ty {
                FLOAT => f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
                HALF_FLOAT | HALF_FLOAT_OES => half(u16::from_le_bytes([b[0], b[1]])),
                UNSIGNED_BYTE => if a.normalized { b[0] as f32 / 255.0 } else { b[0] as f32 },
                BYTE => if a.normalized { (b[0] as i8 as f32 / 127.0).max(-1.0) } else { b[0] as i8 as f32 },
                UNSIGNED_SHORT => { let x = u16::from_le_bytes([b[0], b[1]]); if a.normalized { x as f32 / 65535.0 } else { x as f32 } }
                SHORT => { let x = i16::from_le_bytes([b[0], b[1]]); if a.normalized { (x as f32 / 32767.0).max(-1.0) } else { x as f32 } }
                UNSIGNED_INT => u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32,
                INT => i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32,
                _ => 0.0,
            };
        }
        for (j, o) in out.iter_mut().enumerate().take(lanes.min(4)) { *o = v[j].to_bits(); }
    }

    pub fn draw_arrays(&mut self, mode: u32, first: i32, count: i32) { self.draw_arrays_instanced(mode, first, count, 1) }

    /// `instances` copies, each with its own `gl_InstanceID` and per-instance attributes.
    pub fn draw_arrays_instanced(&mut self, mode: u32, first: i32, count: i32, instances: i32) {
        if first < 0 || count < 0 || instances < 0 { return self.err(INVALID_VALUE); }
        let idx: Vec<u32> = (first as u32..(first + count) as u32).collect();
        self.draw(mode, &idx, instances as u32);
    }

    pub fn draw_elements(&mut self, mode: u32, count: i32, ty: u32, offset: u32) { self.draw_elements_instanced(mode, count, ty, offset, 1) }

    pub fn draw_elements_instanced(&mut self, mode: u32, count: i32, ty: u32, offset: u32, instances: i32) {
        if count < 0 || instances < 0 { return self.err(INVALID_VALUE); }
        let Some(buf) = self.buffers.get(&self.vao_ref().element) else { return self.err(INVALID_OPERATION) };
        let size = match ty { UNSIGNED_BYTE => 1, UNSIGNED_SHORT => 2, UNSIGNED_INT => 4, _ => return self.err(INVALID_ENUM) };
        let mut idx = Vec::with_capacity(count as usize);
        for i in 0..count as usize {
            let o = offset as usize + i * size;
            if o + size > buf.len() { return self.err(INVALID_OPERATION); }
            idx.push(match size { 1 => buf[o] as u32, 2 => u16::from_le_bytes([buf[o], buf[o + 1]]) as u32, _ => u32::from_le_bytes([buf[o], buf[o + 1], buf[o + 2], buf[o + 3]]) });
        }
        self.draw(mode, &idx, instances as u32);
    }

    fn draw(&mut self, mode: u32, idx: &[u32], instances: u32) {
        if idx.is_empty() || instances == 0 { return; }
        let (mut color, mut depth) = (core::mem::take(&mut self.color), core::mem::take(&mut self.depth));
        let mut res = Ok(());
        for inst in 0..instances {
            res = self.draw_into(mode, idx, inst, &mut color, &mut depth);
            if res.is_err() { break; }
        }
        self.color = color;
        self.depth = depth;
        match res { Ok(()) => self.frame += 1, Err(e) => self.err(e) }
    }

    fn draw_into(&self, mode: u32, idx: &[u32], inst: u32, color: &mut [u32], depth: &mut [f32]) -> Result<(), u32> {
        let Some(prog) = self.programs.get(&self.current).and_then(|p| p.linked.as_ref()) else { return Err(INVALID_OPERATION) };
        // Shade each distinct vertex once.
        let (lo, hi) = (*idx.iter().min().unwrap(), *idx.iter().max().unwrap());
        if hi - lo > 1 << 24 { return Err(INVALID_OPERATION); }
        let vao = self.vao_ref().clone();
        let tex_vs = DrawTextures::new(self, prog, true);
        let mut vm = prog.vs.machine();
        let mut cache: Vec<Option<u32>> = vec![None; (hi - lo + 1) as usize];
        let mut verts: Vec<Vert> = Vec::new();
        let mut local = Vec::with_capacity(idx.len());
        for &i in idx {
            let slot = &mut cache[(i - lo) as usize];
            let vi = match slot {
                Some(v) => *v,
                None => {
                    prog.vs.run(&mut vm, &prog.vs_uniforms, &tex_vs, &mut |io, lanes| match io {
                        Io::Location(l) => {
                            let n = lanes.len();
                            // Matrices span consecutive locations, one column each.
                            let cols = if n > 4 { n / if n == 9 { 3 } else if n == 4 { 2 } else { 4 } } else { 1 };
                            let per = n / cols;
                            for c in 0..cols {
                                let loc = (l as usize + c).min(MAX_ATTRIBS - 1);
                                let a = &vao.attribs[loc];
                                let part = &mut lanes[c * per..(c + 1) * per];
                                if a.enabled { self.fetch(a, if a.divisor > 0 { inst / a.divisor } else { i }, part, per) } else {
                                    for (j, p) in part.iter_mut().enumerate() { *p = self.generic[loc][j.min(3)].to_bits(); }
                                }
                            }
                        }
                        Io::VertexIndex => lanes[0] = i,
                        Io::InstanceIndex => lanes[0] = inst,
                        _ => {}
                    });
                    let out = &vm.out;
                    let f = |o: usize| f32::from_bits(out[o]);
                    let p = prog.position as usize;
                    let mut vary = Vec::with_capacity(prog.varying_lanes as usize);
                    for &(vo, _, n) in &prog.links { for k in 0..n as usize { vary.push(f(vo as usize + k)); } }
                    verts.push(Vert { pos: [f(p), f(p + 1), f(p + 2), f(p + 3)], point_size: prog.point_size.map_or(1.0, |o| f(o as usize)), vary });
                    *slot = Some(verts.len() as u32 - 1);
                    verts.len() as u32 - 1
                }
            };
            local.push(vi);
        }
        // Fragment inputs: where each comes from in the packed varyings.
        let mut packed = Vec::new();
        let mut at = 0;
        for &(_, fo, n) in &prog.links { packed.push((fo, at, n)); at += n; }
        let fin: Vec<(Io, u32, Option<u32>)> = prog.fs.inputs.iter().map(|(io, off, n)| (*io, *n, packed.iter().find(|p| p.0 == *off).map(|p| p.1))).collect();
        let tex_fs = DrawTextures::new(self, prog, false);
        let mut fixed = self.fixed;
        fixed.scissor = if self.scissor_test { Some(self.scissor_box) } else { None };
        fixed.polygon_offset = if self.polygon_offset_fill { Some(self.polygon_offset) } else { None };
        fixed.zero_one = prog.zero_one;
        fixed.flat = prog.flat;
        let quads = prog.fs.wants_quads();
        let (w, h) = (self.width as i32, self.height as i32);
        let (run, cores) = parallel();
        if let Some(run) = run.filter(|_| cores > 1 && h >= 2 * cores as i32 && raster::coverage(w, h, &fixed, mode, &local, &verts, PARALLEL_PIXELS) >= PARALLEL_PIXELS) {
            // Bands of rows, one per core, each drawing every primitive into its own
            // rows: pixels see the primitives in the same order, so the frame is the same.
            // Bands start on even rows so 2x2 quads never straddle two.
            let rows = ((h as usize).div_ceil(cores) + 1) & !1;
            let bands: Vec<core::cell::UnsafeCell<(i32, &mut [u32], &mut [f32])>> = color.chunks_mut(rows * w as usize).zip(depth.chunks_mut(rows * w as usize))
                .enumerate().map(|(i, (c, d))| core::cell::UnsafeCell::new(((i * rows) as i32, c, d))).collect();
            struct Shared<T>(T);
            // Each band is touched by exactly one call of the job below.
            unsafe impl<T> Sync for Shared<T> {}
            impl<T> Shared<T> { fn get(&self) -> &T { &self.0 } }
            let shared = Shared(&bands);
            let job = |i: usize| {
                let Some(cell) = shared.get().get(i) else { return };
                let (y0, c, d) = unsafe { &mut *cell.get() };
                let mut shader = FragShader { prog, m: prog.fs.machine(), wide: None, tex: &tex_fs, fin: fin.clone(), quads };
                let mut target = Target { width: w, height: h, y0: *y0, color: c, depth: d };
                raster::assemble(&mut target, &fixed, mode, &local, &verts, &mut shader);
                #[cfg(feature = "native-shaders")]
                self.record_native(shader.wide.as_ref());
            };
            let job = Shared(&job);
            run(bands.len(), &|i| (job.get())(i));
            return Ok(());
        }
        let mut shader = FragShader { prog, m: prog.fs.machine(), wide: None, tex: &tex_fs, fin, quads };
        let mut target = Target { width: w, height: h, y0: 0, color, depth };
        raster::assemble(&mut target, &fixed, mode, &local, &verts, &mut shader);
        #[cfg(feature = "native-shaders")]
        self.record_native(shader.wide.as_ref());
        Ok(())
    }

    /// RGBA8 bytes of a rectangle, bottom row first (readPixels).
    pub fn read_pixels(&self, x: i32, y: i32, w: u32, h: u32) -> Vec<u8> {
        let mut out = vec![0u8; (w * h * 4) as usize];
        for row in 0..h as i32 {
            for col in 0..w as i32 {
                let (px, py) = (x + col, y + row);
                if px < 0 || py < 0 || px >= self.width as i32 || py >= self.height as i32 { continue; }
                let p = self.color[(py as u32 * self.width + px as u32) as usize];
                let o = ((row as u32 * w + col as u32) * 4) as usize;
                out[o..o + 4].copy_from_slice(&p.to_le_bytes());
            }
        }
        out
    }

    // ---- Framebuffers ----
    /// The size a framebuffer draws at: its colour attachment's.
    fn fb_size(&self, f: &Framebuffer) -> Option<(u32, u32)> {
        if let Some((t, face)) = f.color {
            let l = self.textures.get(&t)?.level(face, f.mip)?;
            return (l.width > 0 && l.height > 0).then_some((l.width, l.height));
        }
        f.color_rb.and_then(|r| self.renderbuffers.get(&r).copied()).filter(|s| s.0 > 0 && s.1 > 0)
    }
    /// Puts what was drawn into the bound framebuffer back into its attachments.
    fn fb_store(&mut self) {
        if self.fb == 0 { return; }
        let id = self.fb;
        let Some(mut f) = self.framebuffers.remove(&id) else { return };
        let (w, h) = (self.width, self.height);
        f.depth = core::mem::take(&mut self.depth);
        let mut color = core::mem::take(&mut self.color);
        if f.top_left { flip_color_rows(&mut color, w as usize); }
        match f.color {
            Some((t, face)) => if let Some(l) = self.textures.get_mut(&t).and_then(|t| t.level_mut(face, f.mip)) {
                if l.width == w && l.height == h {
                    match l.class {
                        Class::Norm => l.px = color,
                        Class::Float => l.raw = color.iter().flat_map(|p| [0, 8, 16, 24].map(|s| (((p >> s) & 0xFF) as f32 / 255.0).to_bits())).collect(),
                        _ => {}
                    }
                }
            },
            None => f.rb_pixels = color,
        }
        self.framebuffers.insert(id, f);
    }
    /// Draws into the framebuffer's attachments as they are now.
    fn fb_load(&mut self) {
        let Some(f) = self.framebuffers.get(&self.fb) else { return };
        let (w, h) = self.fb_size(f).unwrap_or((1, 1));
        let f = self.framebuffers.get_mut(&self.fb).unwrap();
        let n = (w * h) as usize;
        let mut color = match f.color {
            Some((t, face)) => match self.textures.get(&t).and_then(|t| t.level(face, f.mip)) {
                Some(l) if l.class == Class::Norm && l.px.len() == n => l.px.clone(),
                Some(l) if l.class == Class::Float && l.raw.len() == 4 * n => (0..n).map(|i| raster::pack([0, 1, 2, 3].map(|k| f32::from_bits(l.raw[4 * i + k])))).collect(),
                _ => vec![0; n],
            },
            None => if f.rb_pixels.len() == n { core::mem::take(&mut f.rb_pixels) } else { vec![0; n] },
        };
        if f.top_left { flip_color_rows(&mut color, w as usize); }
        self.width = w;
        self.height = h;
        self.color = color;
        self.depth = if f.depth.len() == n { core::mem::take(&mut f.depth) } else { vec![1.0; n] };
    }
    pub fn bind_framebuffer(&mut self, id: u32) {
        if id == self.fb { return; }
        self.fb_store();
        if self.fb == 0 {
            self.canvas = Some((self.width, self.height, core::mem::take(&mut self.color), core::mem::take(&mut self.depth)));
        }
        self.fb = id;
        if id == 0 {
            let (w, h, c, d) = self.canvas.take().unwrap();
            self.width = w; self.height = h; self.color = c; self.depth = d;
        } else {
            self.framebuffers.entry(id).or_default();
            self.fb_load();
        }
    }
    /// Attaches a texture (or nothing, with 0) to the bound framebuffer's colour; depth
    /// attachments keep the framebuffer's own depth buffer.
    pub fn framebuffer_texture(&mut self, attachment: u32, target: u32, texture: u32) {
        let face = if (TEXTURE_CUBE_MAP_POSITIVE_X..TEXTURE_CUBE_MAP_POSITIVE_X + 6).contains(&target) { (target - TEXTURE_CUBE_MAP_POSITIVE_X) as usize } else { 0 };
        self.framebuffer_texture_view(attachment, texture, face, 0, false);
    }

    pub fn framebuffer_texture_view(&mut self, attachment: u32, texture: u32, face: usize, mip: usize, top_left: bool) {
        if self.fb == 0 { return self.err(INVALID_OPERATION); }
        if attachment != COLOR_ATTACHMENT0 { return; }
        self.fb_store();
        let f = self.framebuffers.entry(self.fb).or_default();
        f.color = (texture != 0).then_some((texture, face));
        f.mip = mip;
        f.top_left = top_left;
        f.color_rb = None;
        self.fb_load();
    }
    pub fn framebuffer_renderbuffer(&mut self, attachment: u32, rb: u32) {
        if self.fb == 0 { return self.err(INVALID_OPERATION); }
        if attachment != COLOR_ATTACHMENT0 { return; }
        self.fb_store();
        let f = self.framebuffers.entry(self.fb).or_default();
        f.color = None;
        f.color_rb = (rb != 0).then_some(rb);
        f.mip = 0;
        f.top_left = false;
        self.fb_load();
    }
    pub fn bind_renderbuffer(&mut self, id: u32) { self.renderbuffer = id; if id != 0 { self.renderbuffers.entry(id).or_insert((0, 0)); } }
    pub fn renderbuffer_storage(&mut self, w: u32, h: u32) {
        if self.renderbuffer == 0 { return self.err(INVALID_OPERATION); }
        self.renderbuffers.insert(self.renderbuffer, (w.min(MAX_SIZE), h.min(MAX_SIZE)));
        // A framebuffer drawing into it now draws at the new size.
        if self.fb != 0 && self.framebuffers.get(&self.fb).is_some_and(|f| f.color_rb == Some(self.renderbuffer)) { self.fb_store(); self.fb_load(); }
    }
    pub fn delete_framebuffer(&mut self, id: u32) {
        if id == self.fb { self.bind_framebuffer(0); }
        self.framebuffers.remove(&id);
    }
    pub fn delete_renderbuffer(&mut self, id: u32) { self.renderbuffers.remove(&id); if self.renderbuffer == id { self.renderbuffer = 0; } }
    /// Brings the bound framebuffer's texture up to date, so a later draw can sample it
    /// (render to texture, then draw with that texture).
    pub fn sync_framebuffer(&mut self) { if self.fb != 0 { self.fb_store(); self.fb_load(); } }
    /// Copies a rectangle of the read framebuffer's colour into the draw framebuffer
    /// (nearest), as blitFramebuffer does. `read` and `draw` are framebuffer ids.
    pub fn blit_framebuffer(&mut self, read: u32, draw: u32, src: [i32; 4], dst: [i32; 4]) {
        let bound = self.fb;
        self.bind_framebuffer(read);
        let (sw, sh, pixels) = (self.width as i32, self.height as i32, self.color.clone());
        self.bind_framebuffer(draw);
        let (dw, dh) = (self.width as i32, self.height as i32);
        let (sx0, sy0, sx1, sy1) = (src[0], src[1], src[2], src[3]);
        let (dx0, dy0, dx1, dy1) = (dst[0], dst[1], dst[2], dst[3]);
        if dx1 != dx0 && dy1 != dy0 {
            for y in dy0.min(dy1).max(0)..dy0.max(dy1).min(dh) {
                for x in dx0.min(dx1).max(0)..dx0.max(dx1).min(dw) {
                    let fx = (x - dx0) as f32 + 0.5;
                    let fy = (y - dy0) as f32 + 0.5;
                    let u = sx0 + libm::floorf(fx * (sx1 - sx0) as f32 / (dx1 - dx0) as f32) as i32;
                    let v = sy0 + libm::floorf(fy * (sy1 - sy0) as f32 / (dy1 - dy0) as f32) as i32;
                    if u < 0 || v < 0 || u >= sw || v >= sh { continue; }
                    self.color[(y * dw + x) as usize] = pixels[(v * sw + u) as usize];
                }
            }
        }
        self.frame += 1;
        self.bind_framebuffer(bound);
    }

    /// The drawing buffer as a picture: 0xAARRGGBB, top row first, un-premultiplied.
    /// `alpha: false` contexts are shown opaque.
    /// The canvas's own size (a bound framebuffer may differ).
    pub fn canvas_size(&self) -> (u32, u32) {
        match &self.canvas { Some((w, h, _, _)) => (*w as u32, *h as u32), None => (self.width as u32, self.height as u32) }
    }

    pub fn present(&self, alpha: bool) -> Vec<u32> {
        let (w, h, color) = match &self.canvas { Some((w, h, c, _)) => (*w as usize, *h as usize, c), None => (self.width as usize, self.height as usize, &self.color) };
        let mut out = vec![0u32; w * h];
        for y in 0..h {
            let src = &color[(h - 1 - y) * w..(h - y) * w];
            for (x, &p) in src.iter().enumerate() {
                let (r, g, b, a) = (p & 0xFF, (p >> 8) & 0xFF, (p >> 16) & 0xFF, p >> 24);
                out[y * w + x] = if !alpha || a == 255 { 0xFF00_0000 | r << 16 | g << 8 | b } else if a == 0 { 0 } else {
                    let un = |c: u32| ((c * 255 + a / 2) / a).min(255);
                    a << 24 | un(r) << 16 | un(g) << 8 | un(b)
                };
            }
        }
        out
    }
}

fn half(h: u16) -> f32 {
    let (s, e, m) = ((h >> 15) as u32, ((h >> 10) & 0x1F) as u32, (h & 0x3FF) as u32);
    let bits = if e == 0 {
        if m == 0 { s << 31 } else {
            let mut e2 = 127 - 15 + 1;
            let mut m2 = m;
            while m2 & 0x400 == 0 { m2 <<= 1; e2 -= 1; }
            s << 31 | (e2 as u32) << 23 | (m2 & 0x3FF) << 13
        }
    } else if e == 31 { s << 31 | 0xFF << 23 | m << 13 } else { s << 31 | (e + 127 - 15) << 23 | m << 13 };
    f32::from_bits(bits)
}

/// Texture lookups for one stage of one draw: texture global -> bound texture.
/// A unit's binding slot for a texture target.
fn unit_slot(target: u32) -> Option<usize> {
    match target { TEXTURE_2D => Some(0), TEXTURE_CUBE_MAP => Some(1), TEXTURE_3D => Some(2), TEXTURE_2D_ARRAY => Some(3), _ => None }
}

/// The unit slot a sampler of `kind` reads.
fn kind_slot(kind: SamplerKind) -> usize {
    match kind { SamplerKind::Cube => 1, SamplerKind::D3 => 2, SamplerKind::D2Array => 3, _ => 0 }
}

struct DrawTextures<'a> {
    by_global: Vec<Option<&'a Texture>>,
}

impl<'a> DrawTextures<'a> {
    fn new(ctx: &'a Context, prog: &Program, vs: bool) -> Self {
        let mut by_global: Vec<Option<&Texture>> = Vec::new();
        for s in &prog.samplers {
            let globals = if vs { &s.vs_globals } else { &s.fs_globals };
            let slot = kind_slot(s.kind);
            for (i, g) in globals.iter().enumerate() {
                let unit = s.units.get(i).copied().unwrap_or(0).clamp(0, MAX_UNITS as i32 - 1) as usize;
                let id = ctx.units[unit][slot];
                let g = *g as usize;
                if by_global.len() <= g { by_global.resize(g + 1, None); }
                by_global[g] = ctx.textures.get(&id);
            }
        }
        DrawTextures { by_global }
    }
}

impl Textures for DrawTextures<'_> {
    fn sample(&self, global: u32, coord: [f32; 4], lod: exec::Lod, depth_ref: Option<f32>) -> [f32; 4] {
        match self.by_global.get(global as usize).copied().flatten() {
            Some(t) => t.sample(coord, depth_ref, &lod),
            None => [0.0, 0.0, 0.0, 1.0],
        }
    }
    fn load_level(&self, global: u32, coord: [i32; 3], level: usize) -> [u32; 4] {
        self.by_global.get(global as usize).copied().flatten().map_or([0; 4], |t| t.load_level(coord, level))
    }
    fn size(&self, global: u32) -> [u32; 3] {
        self.by_global.get(global as usize).copied().flatten().map_or([0; 3], |t| match t.faces.first() { Some(l) => [l.width, l.height, if t.layered() { t.faces.len() as u32 } else { 1 }], None => [0; 3] })
    }
}

struct FragShader<'a> {
    prog: &'a Program,
    m: exec::Machine,
    wide: Option<exec::WideMachine>,
    tex: &'a DrawTextures<'a>,
    fin: Vec<(Io, u32, Option<u32>)>,
    quads: bool,
}

impl FragShader<'_> {
    fn fill(fin: &[(Io, u32, Option<u32>)], frag: &Frag, vary: &[f32], io: Io, lanes: &mut [u32]) {
        match io {
            Io::Location(_) => {
                if let Some((_, n, Some(at))) = fin.iter().find(|(i, _, _)| *i == io) {
                    for k in 0..(*n as usize).min(lanes.len()) { lanes[k] = vary.get(*at as usize + k).copied().unwrap_or(0.0).to_bits(); }
                }
            }
            Io::Position => {
                let v = [frag.x, frag.y, frag.z, frag.inv_w];
                for (k, l) in lanes.iter_mut().enumerate().take(4) { *l = v[k].to_bits(); }
            }
            Io::FrontFacing => lanes[0] = frag.front as u32,
            Io::PointCoord => { lanes[0] = frag.point[0].to_bits(); if lanes.len() > 1 { lanes[1] = frag.point[1].to_bits(); } }
            _ => {}
        }
    }

    fn result(&self, out: impl Fn(u32) -> u32) -> ([f32; 4], Option<f32>) {
        let c = match self.prog.color {
            Some((o, n)) => {
                let mut c = [0f32, 0.0, 0.0, 1.0];
                for k in 0..(n as usize).min(4) { c[k] = f32::from_bits(out(o + k as u32)); }
                c
            }
            None => [0.0; 4],
        };
        let z = self.prog.frag_depth.map(|o| f32::from_bits(out(o)).clamp(0.0, 1.0));
        (c, z)
    }
}

impl Shade for FragShader<'_> {
    fn writes_depth(&self) -> bool { self.prog.frag_depth.is_some() }
    fn batch(&self) -> usize { exec::WIDE }
    fn quads(&self) -> bool { self.quads }
    fn shade(&mut self, frag: &Frag, vary: &[f32]) -> Option<([f32; 4], Option<f32>)> {
        let fin = &self.fin;
        let ok = self.prog.fs.run(&mut self.m, &self.prog.fs_uniforms, self.tex, &mut |io, lanes| Self::fill(fin, frag, vary, io, lanes));
        if !ok { return None; }
        let out = &self.m.out;
        Some(self.result(|k| out[k as usize]))
    }
    fn shade_many(&mut self, frags: &[Frag], vary: &[f32], stride: usize, out: &mut [Option<([f32; 4], Option<f32>)>]) {
        let mut wm = self.wide.take().unwrap_or_else(|| self.prog.fs.wide_machine());
        wm.quads = self.quads;
        let fs = &self.prog.fs;
        for (b, (fr, o)) in frags.chunks(exec::WIDE).zip(out.chunks_mut(exec::WIDE)).enumerate() {
            let base = b * exec::WIDE;
            for &(io, off, n) in &fs.inputs {
                match io {
                    Io::Location(_) => {
                        let Some(&(_, fnum, Some(at))) = self.fin.iter().find(|(i, _, _)| *i == io) else { continue };
                        for k in 0..n.min(fnum) {
                            let row = wm.reg(off + k);
                            for (l, v) in row.iter_mut().enumerate().take(fr.len()) {
                                *v = vary.get((base + l) * stride + (at + k) as usize).copied().unwrap_or(0.0).to_bits();
                            }
                        }
                    }
                    Io::Position => for k in 0..n.min(4) {
                        let row = wm.reg(off + k);
                        for (l, f) in fr.iter().enumerate() { row[l] = [f.x, f.y, f.z, f.inv_w][k as usize].to_bits(); }
                    },
                    Io::FrontFacing => { let row = wm.reg(off); for (l, f) in fr.iter().enumerate() { row[l] = f.front as u32; } }
                    Io::PointCoord => for k in 0..n.min(2) {
                        let row = wm.reg(off + k);
                        for (l, f) in fr.iter().enumerate() { row[l] = f.point[k as usize].to_bits(); }
                    },
                    _ => {}
                }
            }
            let live = fs.run_rows(&mut wm, fr.len(), &self.prog.fs_uniforms, self.tex);
            for (l, slot) in o.iter_mut().enumerate() {
                *slot = if (live >> l) & 1 != 0 { Some(self.result(|k| wm.out(l, k))) } else { None };
            }
        }
        self.wide = Some(wm);
    }
}
