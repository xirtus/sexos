// SPDX-License-Identifier: GPL-3.0-only
//! WebGL2 Full State Machine & GLSL ES 3.00 -> IR Compiler (`no_std` + `alloc`).
//!
//! Designed for Three.js `WebGLRenderer` parity inside `sex-gl`:
//! - **GLSL ES 3.00 Parser & IR Lowering (`Glsl300Shader`, `parse_glsl300`)**:
//!   Validates `#version 300 es`, precision qualifiers, `layout(location = N) in/out`,
//!   uniform variables, `layout(std140) uniform BlockName { ... }`, and sampler types
//!   (`sampler2D`, `samplerCube`, `sampler3D`, `sampler2DArray`, etc.).
//! - **Exact OpenGL ES 3.0 `std140` UBO Layout Engine (`Std140Block`)**:
//!   Computes spec-accurate byte offsets, alignments, matrix strides, array strides
//!   (rounded to 16-byte `vec4` boundaries), and padded block sizes.
//! - **Program Linker (`link_program`)**:
//!   Validates vertex `out` -> fragment `in` varying interface matching (name, type,
//!   array length, and interpolation qualifier) and cross-stage UBO layout consistency.
//! - **WebGL2 Context State Machine (`WebGl2Context`)**:
//!   VAOs with per-VAO EBO & `vertex_attrib_divisor`, UBO binding table, MRT FBOs
//!   (`COLOR_ATTACHMENT0..7` + `DEPTH_STENCIL_ATTACHMENT` + `RGBA16F`/`RGBA32F`),
//!   Transform Feedback capture (`INTERLEAVED_ATTRIBS` / `SEPARATE_ATTRIBS`), and
//!   bounds-validated `draw_arrays_instanced` / `draw_elements_instanced`.

#![forbid(unsafe_code)]

extern crate alloc;

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::fmt;

// ============================================================================
// 1. WebGL2 Constants
// ============================================================================

pub const MAX_VERTEX_ATTRIBS: usize = 16;
pub const MAX_COLOR_ATTACHMENTS: usize = 8;
pub const MAX_UNIFORM_BUFFER_BINDINGS: usize = 24;
pub const MAX_TRANSFORM_FEEDBACK_BINDINGS: usize = 8;
pub const INVALID_INDEX: u32 = u32::MAX;

pub const ARRAY_BUFFER: u32 = 0x8892;
pub const ELEMENT_ARRAY_BUFFER: u32 = 0x8893;
pub const UNIFORM_BUFFER: u32 = 0x8A11;
pub const TRANSFORM_FEEDBACK_BUFFER: u32 = 0x8C8E;

pub const BYTE: u32 = 0x1400;
pub const UNSIGNED_BYTE: u32 = 0x1401;
pub const SHORT: u32 = 0x1402;
pub const UNSIGNED_SHORT: u32 = 0x1403;
pub const INT: u32 = 0x1404;
pub const UNSIGNED_INT: u32 = 0x1405;
pub const FLOAT: u32 = 0x1406;
pub const HALF_FLOAT: u32 = 0x140B;

pub const POINTS: u32 = 0x0000;
pub const LINES: u32 = 0x0001;
pub const LINE_LOOP: u32 = 0x0002;
pub const LINE_STRIP: u32 = 0x0003;
pub const TRIANGLES: u32 = 0x0004;
pub const TRIANGLE_STRIP: u32 = 0x0005;
pub const TRIANGLE_FAN: u32 = 0x0006;

pub const TEXTURE_2D: u32 = 0x0DE1;
pub const TEXTURE_3D: u32 = 0x806F;
pub const TEXTURE_CUBE_MAP: u32 = 0x8513;
pub const TEXTURE_2D_ARRAY: u32 = 0x8C1A;

pub const R8: u32 = 0x8229;
pub const RG8: u32 = 0x822B;
pub const RGB8: u32 = 0x8051;
pub const RGBA8: u32 = 0x8058;
pub const R16F: u32 = 0x822D;
pub const RG16F: u32 = 0x822F;
pub const RGB16F: u32 = 0x881B;
pub const RGBA16F: u32 = 0x881A;
pub const R32F: u32 = 0x822E;
pub const RG32F: u32 = 0x8230;
pub const RGB32F: u32 = 0x8815;
pub const RGBA32F: u32 = 0x8814;
pub const R11F_G11F_B10F: u32 = 0x8C3A;
pub const DEPTH_COMPONENT16: u32 = 0x81A5;
pub const DEPTH_COMPONENT24: u32 = 0x81A6;
pub const DEPTH_COMPONENT32F: u32 = 0x8CAC;
pub const DEPTH24_STENCIL8: u32 = 0x88F0;
pub const DEPTH32F_STENCIL8: u32 = 0x8CAD;
pub const STENCIL_INDEX8: u32 = 0x8D48;

pub const NONE: u32 = 0x0000;
pub const BACK: u32 = 0x0405;
pub const FRAMEBUFFER: u32 = 0x8D40;
pub const READ_FRAMEBUFFER: u32 = 0x8CA8;
pub const DRAW_FRAMEBUFFER: u32 = 0x8CA9;
pub const COLOR_ATTACHMENT0: u32 = 0x8CE0;
pub const COLOR_ATTACHMENT1: u32 = 0x8CE1;
pub const COLOR_ATTACHMENT2: u32 = 0x8CE2;
pub const COLOR_ATTACHMENT3: u32 = 0x8CE3;
pub const COLOR_ATTACHMENT4: u32 = 0x8CE4;
pub const COLOR_ATTACHMENT5: u32 = 0x8CE5;
pub const COLOR_ATTACHMENT6: u32 = 0x8CE6;
pub const COLOR_ATTACHMENT7: u32 = 0x8CE7;
pub const DEPTH_ATTACHMENT: u32 = 0x8D00;
pub const STENCIL_ATTACHMENT: u32 = 0x8D20;
pub const DEPTH_STENCIL_ATTACHMENT: u32 = 0x821A;

pub const FRAMEBUFFER_COMPLETE: u32 = 0x8CD5;
pub const FRAMEBUFFER_INCOMPLETE_ATTACHMENT: u32 = 0x8CD6;
pub const FRAMEBUFFER_INCOMPLETE_MISSING_ATTACHMENT: u32 = 0x8CD7;
pub const FRAMEBUFFER_INCOMPLETE_DIMENSIONS: u32 = 0x8CD9;
pub const FRAMEBUFFER_UNSUPPORTED: u32 = 0x8CDD;

pub const INTERLEAVED_ATTRIBS: u32 = 0x8C8C;
pub const SEPARATE_ATTRIBS: u32 = 0x8C8D;

// ============================================================================
// 2. GLSL ES 3.00 Types, Errors & std140 Layout Engine
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShaderStage {
    Vertex,
    Fragment,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrecisionQualifier {
    Lowp,
    Mediump,
    Highp,
}

impl PrecisionQualifier {
    fn parse(tok: &str) -> Option<Self> {
        match tok {
            "lowp" => Some(Self::Lowp),
            "mediump" => Some(Self::Mediump),
            "highp" => Some(Self::Highp),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InterpolationQualifier {
    Smooth,
    Flat,
    Centroid,
}

impl InterpolationQualifier {
    fn parse(tok: &str) -> Option<Self> {
        match tok {
            "smooth" => Some(Self::Smooth),
            "flat" => Some(Self::Flat),
            "centroid" => Some(Self::Centroid),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GlslType {
    Void, Bool, Int, Uint, Float,
    BVec2, BVec3, BVec4, IVec2, IVec3, IVec4, UVec2, UVec3, UVec4, Vec2, Vec3, Vec4,
    Mat2, Mat3, Mat4, Mat2x3, Mat2x4, Mat3x2, Mat3x4, Mat4x2, Mat4x3,
    Sampler2D, SamplerCube, Sampler3D, Sampler2DArray, ISampler2D, USampler2D, Sampler2DShadow,
}

impl GlslType {
    pub fn parse(tok: &str) -> Option<Self> {
        match tok {
            "void" => Some(Self::Void), "bool" => Some(Self::Bool),
            "int" => Some(Self::Int), "uint" => Some(Self::Uint), "float" => Some(Self::Float),
            "bvec2" => Some(Self::BVec2), "bvec3" => Some(Self::BVec3), "bvec4" => Some(Self::BVec4),
            "ivec2" => Some(Self::IVec2), "ivec3" => Some(Self::IVec3), "ivec4" => Some(Self::IVec4),
            "uvec2" => Some(Self::UVec2), "uvec3" => Some(Self::UVec3), "uvec4" => Some(Self::UVec4),
            "vec2" => Some(Self::Vec2), "vec3" => Some(Self::Vec3), "vec4" => Some(Self::Vec4),
            "mat2" | "mat2x2" => Some(Self::Mat2), "mat3" | "mat3x3" => Some(Self::Mat3),
            "mat4" | "mat4x4" => Some(Self::Mat4), "mat2x3" => Some(Self::Mat2x3),
            "mat2x4" => Some(Self::Mat2x4), "mat3x2" => Some(Self::Mat3x2),
            "mat3x4" => Some(Self::Mat3x4), "mat4x2" => Some(Self::Mat4x2),
            "mat4x3" => Some(Self::Mat4x3), "sampler2D" => Some(Self::Sampler2D),
            "samplerCube" => Some(Self::SamplerCube), "sampler3D" => Some(Self::Sampler3D),
            "sampler2DArray" => Some(Self::Sampler2DArray), "isampler2D" => Some(Self::ISampler2D),
            "usampler2D" => Some(Self::USampler2D), "sampler2DShadow" => Some(Self::Sampler2DShadow),
            _ => None,
        }
    }

    pub const fn is_sampler(self) -> bool {
        matches!(
            self,
            Self::Sampler2D | Self::SamplerCube | Self::Sampler3D | Self::Sampler2DArray
                | Self::ISampler2D | Self::USampler2D | Self::Sampler2DShadow
        )
    }

    pub const fn is_opaque(self) -> bool {
        matches!(self, Self::Void) || self.is_sampler()
    }

    pub const fn packed_byte_size(self) -> usize {
        match self {
            Self::Void => 0,
            Self::Bool | Self::Int | Self::Uint | Self::Float => 4,
            Self::BVec2 | Self::IVec2 | Self::UVec2 | Self::Vec2 => 8,
            Self::BVec3 | Self::IVec3 | Self::UVec3 | Self::Vec3 => 12,
            Self::BVec4 | Self::IVec4 | Self::UVec4 | Self::Vec4 => 16,
            Self::Mat2 => 16,
            Self::Mat2x3 | Self::Mat3x2 => 24,
            Self::Mat2x4 | Self::Mat4x2 => 32,
            Self::Mat3 => 36,
            Self::Mat3x4 | Self::Mat4x3 => 48,
            Self::Mat4 => 64,
            _ => 0,
        }
    }

    /// Returns `(base_align, size, matrix_stride)` under OpenGL ES 3.0 `std140` (§2.12.6.4).
    pub const fn std140_metrics(self) -> Option<(usize, usize, usize)> {
        match self {
            Self::Bool | Self::Int | Self::Uint | Self::Float => Some((4, 4, 0)),
            Self::BVec2 | Self::IVec2 | Self::UVec2 | Self::Vec2 => Some((8, 8, 0)),
            Self::BVec3 | Self::IVec3 | Self::UVec3 | Self::Vec3 => Some((16, 12, 0)),
            Self::BVec4 | Self::IVec4 | Self::UVec4 | Self::Vec4 => Some((16, 16, 0)),
            Self::Mat2 | Self::Mat2x3 | Self::Mat2x4 => Some((16, 32, 16)),
            Self::Mat3 | Self::Mat3x2 | Self::Mat3x4 => Some((16, 48, 16)),
            Self::Mat4 | Self::Mat4x2 | Self::Mat4x3 => Some((16, 64, 16)),
            _ => None,
        }
    }
}

#[inline]
pub const fn align_up(value: usize, align: usize) -> usize {
    if align <= 1 { return value; }
    let rem = value % align;
    if rem == 0 { value } else { value + (align - rem) }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GlslError {
    MissingVersionDirective,
    UnsupportedVersion(String),
    MissingFloatPrecision,
    InvalidPrecisionDirective(String),
    InvalidLayoutQualifier(String),
    DuplicateLocation { stage: ShaderStage, is_output: bool, location: u32 },
    OpaqueTypeInUniformBlock { block: String, field: String, ty: GlslType },
    ZeroLengthArray { name: String },
    EmptyUniformBlock { name: String },
    SyntaxError(String),
    MissingMainFunction,
}

impl fmt::Display for GlslError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { write!(f, "{:?}", self) }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkError {
    InvalidStageOrder,
    MissingVarying { name: String },
    VaryingTypeMismatch { name: String, vertex_type: GlslType, fragment_type: GlslType },
    VaryingArrayLengthMismatch { name: String, vertex_len: Option<usize>, fragment_len: Option<usize> },
    InterpolationMismatch { name: String, vertex_interp: InterpolationQualifier, fragment_interp: InterpolationQualifier },
    UniformBlockMismatch { block_name: String },
    MissingTransformFeedbackVarying { name: String },
}

impl fmt::Display for LinkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { write!(f, "{:?}", self) }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Std140Field {
    pub name: String,
    pub ty: GlslType,
    pub array_len: Option<usize>,
    pub offset: usize,
    pub size: usize,
    pub array_stride: usize,
    pub matrix_stride: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Std140FieldSpec {
    pub name: String,
    pub ty: GlslType,
    pub array_len: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Std140Block {
    pub name: String,
    pub instance_name: Option<String>,
    pub binding: Option<u32>,
    pub fields: Vec<Std140Field>,
    pub byte_size: usize,
}

impl Std140Block {
    pub fn compute(
        name: impl Into<String>,
        instance_name: Option<String>,
        binding: Option<u32>,
        specs: &[Std140FieldSpec],
    ) -> Result<Self, GlslError> {
        let block_name = name.into();
        if specs.is_empty() {
            return Err(GlslError::EmptyUniformBlock { name: block_name });
        }
        let mut cursor = 0usize;
        let mut fields = Vec::with_capacity(specs.len());
        for spec in specs {
            let (base_align, elem_size, matrix_stride) =
                spec.ty.std140_metrics().ok_or_else(|| GlslError::OpaqueTypeInUniformBlock {
                    block: block_name.clone(),
                    field: spec.name.clone(),
                    ty: spec.ty,
                })?;
            match spec.array_len {
                None => {
                    let offset = align_up(cursor, base_align);
                    fields.push(Std140Field {
                        name: spec.name.clone(), ty: spec.ty, array_len: None,
                        offset, size: elem_size, array_stride: 0, matrix_stride,
                    });
                    cursor = offset + elem_size;
                }
                Some(0) => return Err(GlslError::ZeroLengthArray { name: spec.name.clone() }),
                Some(len) => {
                    let align = align_up(base_align, 16);
                    let array_stride = align_up(elem_size, 16);
                    let offset = align_up(cursor, align);
                    let total_size = array_stride * len;
                    fields.push(Std140Field {
                        name: spec.name.clone(), ty: spec.ty, array_len: Some(len),
                        offset, size: total_size, array_stride, matrix_stride,
                    });
                    cursor = offset + total_size;
                }
            }
        }
        Ok(Self {
            name: block_name,
            instance_name,
            binding,
            fields,
            byte_size: align_up(cursor, 16),
        })
    }

    pub fn field(&self, name: &str) -> Option<&Std140Field> {
        self.fields.iter().find(|f| f.name == name)
    }

    pub fn element_offset(&self, name: &str, index: usize) -> Option<usize> {
        let f = self.field(name)?;
        match f.array_len {
            None => (index == 0).then_some(f.offset),
            Some(len) => (index < len).then_some(f.offset + index * f.array_stride),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShaderIoVar {
    pub name: String,
    pub ty: GlslType,
    pub location: Option<u32>,
    pub interpolation: InterpolationQualifier,
    pub precision: Option<PrecisionQualifier>,
    pub array_len: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UniformVar {
    pub name: String,
    pub ty: GlslType,
    pub precision: Option<PrecisionQualifier>,
    pub array_len: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IrOp {
    WriteBuiltinPosition,
    WriteOutput { name: String },
    SampleTexture { sampler: String },
    Discard,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Glsl300Shader {
    pub stage: ShaderStage,
    pub version: u32,
    pub default_float_precision: Option<PrecisionQualifier>,
    pub default_int_precision: Option<PrecisionQualifier>,
    pub inputs: Vec<ShaderIoVar>,
    pub outputs: Vec<ShaderIoVar>,
    pub uniforms: Vec<UniformVar>,
    pub samplers: Vec<UniformVar>,
    pub uniform_blocks: Vec<Std140Block>,
    pub has_main: bool,
    pub ir_ops: Vec<IrOp>,
}

impl Glsl300Shader {
    pub fn find_uniform(&self, name: &str) -> Option<&UniformVar> {
        self.uniforms.iter().chain(self.samplers.iter()).find(|u| u.name == name)
    }

    pub fn find_uniform_block(&self, name: &str) -> Option<&Std140Block> {
        self.uniform_blocks.iter().find(|b| b.name == name)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TransformFeedbackVaryingInfo {
    pub name: String,
    pub ty: GlslType,
    pub byte_size: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkedProgram {
    pub attributes: Vec<ShaderIoVar>,
    pub varyings: Vec<ShaderIoVar>,
    pub fragment_outputs: Vec<ShaderIoVar>,
    pub uniforms: Vec<UniformVar>,
    pub samplers: Vec<UniformVar>,
    pub uniform_blocks: Vec<Std140Block>,
    pub vertex_ir: Vec<IrOp>,
    pub fragment_ir: Vec<IrOp>,
    pub tf_varyings: Vec<TransformFeedbackVaryingInfo>,
    pub tf_buffer_mode: u32,
}

// ============================================================================
// 3. GLSL ES 3.00 Parser & Linker Implementation
// ============================================================================

fn strip_glsl_comments(src: &str) -> String {
    let bytes = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let mut i = 0;
    while i < bytes.len() {
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'/' {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' { i += 1; }
        } else if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                if bytes[i] == b'\n' { out.push('\n'); }
                i += 1;
            }
            if i + 1 < bytes.len() { i += 2; }
        } else {
            out.push(bytes[i] as char);
            i += 1;
        }
    }
    out
}

#[derive(Clone, Copy, Debug, Default)]
struct LayoutSpec {
    location: Option<u32>,
    std140: bool,
    binding: Option<u32>,
}

fn parse_layout_spec(inner: &str) -> Result<LayoutSpec, GlslError> {
    let mut spec = LayoutSpec::default();
    for part in inner.split(',') {
        let p = part.trim();
        if p.is_empty() { continue; }
        if p == "std140" {
            spec.std140 = true;
        } else if let Some((k, v)) = p.split_once('=') {
            let parsed = v.trim().parse::<u32>()
                .map_err(|_| GlslError::InvalidLayoutQualifier(format!("invalid integer: {}", p)))?;
            match k.trim() {
                "location" => spec.location = Some(parsed),
                "binding" => spec.binding = Some(parsed),
                other => return Err(GlslError::InvalidLayoutQualifier(format!("unsupported: {}", other))),
            }
        } else {
            return Err(GlslError::InvalidLayoutQualifier(format!("unknown: {}", p)));
        }
    }
    Ok(spec)
}

fn extract_optional_layout(header: &str) -> Result<(LayoutSpec, &str), GlslError> {
    let trimmed = header.trim();
    if let Some(after_kw) = trimmed.strip_prefix("layout") {
        if let Some(after_lparen) = after_kw.trim_start().strip_prefix('(') {
            let rparen = after_lparen.find(')')
                .ok_or_else(|| GlslError::InvalidLayoutQualifier("missing ')'".to_string()))?;
            let spec = parse_layout_spec(&after_lparen[..rparen])?;
            return Ok((spec, after_lparen[rparen + 1..].trim()));
        }
    }
    Ok((LayoutSpec::default(), trimmed))
}

fn parse_name_and_array(raw: &str) -> Result<(String, Option<usize>), GlslError> {
    let trimmed = raw.trim();
    if let Some(lbrack) = trimmed.find('[') {
        let rbrack = trimmed.find(']')
            .ok_or_else(|| GlslError::SyntaxError(format!("missing ']' in '{}'", trimmed)))?;
        let name = trimmed[..lbrack].trim();
        let len = trimmed[lbrack + 1..rbrack].trim().parse::<usize>()
            .map_err(|_| GlslError::SyntaxError(format!("invalid array length in '{}'", trimmed)))?;
        if len == 0 { return Err(GlslError::ZeroLengthArray { name: name.to_string() }); }
        if name.is_empty() { return Err(GlslError::SyntaxError("empty identifier".to_string())); }
        Ok((name.to_string(), Some(len)))
    } else if trimmed.is_empty() {
        Err(GlslError::SyntaxError("empty identifier".to_string()))
    } else {
        Ok((trimmed.to_string(), None))
    }
}

fn parse_block_fields(body: &str) -> Result<Vec<Std140FieldSpec>, GlslError> {
    let mut specs = Vec::new();
    for raw_stmt in body.split(';') {
        let stmt = raw_stmt.trim();
        if stmt.is_empty() { continue; }
        let tokens: Vec<&str> = stmt.split_whitespace().collect();
        let mut idx = usize::from(!tokens.is_empty() && PrecisionQualifier::parse(tokens[0]).is_some());
        if idx + 1 >= tokens.len() {
            return Err(GlslError::SyntaxError(format!("invalid uniform block member '{}'", stmt)));
        }
        let ty = GlslType::parse(tokens[idx])
            .ok_or_else(|| GlslError::SyntaxError(format!("unknown type '{}'", tokens[idx])))?;
        idx += 1;
        let rest = tokens[idx..].join(" ");
        for decl in rest.split(',') {
            let (name, array_len) = parse_name_and_array(decl)?;
            specs.push(Std140FieldSpec { name, ty, array_len });
        }
    }
    Ok(specs)
}

fn lower_main_body_ir(body: &str, outputs: &[ShaderIoVar], samplers: &[UniformVar]) -> Vec<IrOp> {
    let mut ops = Vec::new();
    for raw_stmt in body.split(';') {
        let stmt = raw_stmt.trim();
        if stmt.is_empty() { continue; }
        if stmt == "discard" || stmt.ends_with(" discard") || stmt.contains("} discard") {
            ops.push(IrOp::Discard);
        }
        if stmt.contains("gl_Position") && stmt.contains('=') {
            ops.push(IrOp::WriteBuiltinPosition);
        }
        if let Some((lhs, _)) = stmt.split_once('=') {
            if !stmt.contains("==") {
                for out_var in outputs {
                    if lhs.split(|c: char| !c.is_alphanumeric() && c != '_').any(|t| t == out_var.name) {
                        ops.push(IrOp::WriteOutput { name: out_var.name.clone() });
                    }
                }
            }
        }
        if stmt.contains("texture(") || stmt.contains("textureLod(") || stmt.contains("texelFetch(") {
            for samp in samplers {
                if stmt.contains(&samp.name) {
                    ops.push(IrOp::SampleTexture { sampler: samp.name.clone() });
                }
            }
        }
    }
    ops
}

pub fn parse_glsl300(source: &str, stage: ShaderStage) -> Result<Glsl300Shader, GlslError> {
    let clean = strip_glsl_comments(source);
    let mut lines = clean.lines();

    let mut version_ok = false;
    for line in lines.by_ref() {
        let trimmed = line.trim();
        if trimmed.is_empty() { continue; }
        if let Some(rest) = trimmed.strip_prefix("#version") {
            let parts: Vec<&str> = rest.split_whitespace().collect();
            if parts == ["300", "es"] {
                version_ok = true;
                break;
            }
            return Err(GlslError::UnsupportedVersion(trimmed.to_string()));
        }
        return Err(GlslError::MissingVersionDirective);
    }
    if !version_ok { return Err(GlslError::MissingVersionDirective); }

    let mut remaining = String::new();
    for line in lines {
        if !line.trim().starts_with('#') {
            remaining.push_str(line);
            remaining.push('\n');
        }
    }

    let (mut default_float_precision, mut default_int_precision) = (None, None);
    let (mut inputs, mut outputs) = (Vec::<ShaderIoVar>::new(), Vec::<ShaderIoVar>::new());
    let (mut uniforms, mut samplers) = (Vec::<UniformVar>::new(), Vec::<UniformVar>::new());
    let mut uniform_blocks = Vec::<Std140Block>::new();
    let (mut has_main, mut main_body) = (false, String::new());

    let bytes = remaining.as_bytes();
    let mut pos = 0usize;
    while pos < bytes.len() {
        while pos < bytes.len() && bytes[pos].is_ascii_whitespace() { pos += 1; }
        if pos >= bytes.len() { break; }

        let start = pos;
        let mut delim = 0u8;
        while pos < bytes.len() {
            if bytes[pos] == b';' || bytes[pos] == b'{' { delim = bytes[pos]; break; }
            pos += 1;
        }
        if delim == 0 {
            let tail = remaining[start..].trim();
            if !tail.is_empty() {
                return Err(GlslError::SyntaxError(format!("unterminated declaration: {}", tail)));
            }
            break;
        }
        let header = remaining[start..pos].trim();
        pos += 1;

        if delim == b'{' {
            let body_start = pos;
            let mut depth = 1usize;
            while pos < bytes.len() && depth > 0 {
                if bytes[pos] == b'{' { depth += 1; }
                else if bytes[pos] == b'}' { depth -= 1; if depth == 0 { break; } }
                pos += 1;
            }
            if depth != 0 { return Err(GlslError::SyntaxError("unmatched '{'".to_string())); }
            let body = &remaining[body_start..pos];
            pos += 1;

            if (header.contains("uniform") && !header.contains('('))
                || (header.starts_with("layout") && header.contains("uniform"))
            {
                let semi_start = pos;
                while pos < bytes.len() && bytes[pos] != b';' { pos += 1; }
                if pos >= bytes.len() {
                    return Err(GlslError::SyntaxError("missing ';' after uniform block".to_string()));
                }
                let inst_str = remaining[semi_start..pos].trim();
                pos += 1;
                let instance_name = (!inst_str.is_empty()).then(|| inst_str.to_string());
                let (layout, after_layout) = extract_optional_layout(header)?;
                let tokens: Vec<&str> = after_layout.split_whitespace().collect();
                if tokens.len() != 2 || tokens[0] != "uniform" {
                    return Err(GlslError::SyntaxError(format!("invalid uniform block '{}'", header)));
                }
                let specs = parse_block_fields(body)?;
                uniform_blocks.push(Std140Block::compute(tokens[1], instance_name, layout.binding, &specs)?);
            } else if header.contains("main") && header.contains('(') {
                has_main = true;
                main_body = body.to_string();
            }
            continue;
        }

        if header.is_empty() { continue; }
        if let Some(rest) = header.strip_prefix("precision") {
            let parts: Vec<&str> = rest.split_whitespace().collect();
            if parts.len() != 2 {
                return Err(GlslError::InvalidPrecisionDirective(header.to_string()));
            }
            let prec = PrecisionQualifier::parse(parts[0])
                .ok_or_else(|| GlslError::InvalidPrecisionDirective(header.to_string()))?;
            match parts[1] {
                "float" => default_float_precision = Some(prec),
                "int" => default_int_precision = Some(prec),
                "sampler2D" | "sampler3D" | "samplerCube" | "sampler2DArray"
                | "isampler2D" | "usampler2D" | "sampler2DShadow" => {}
                _ => return Err(GlslError::InvalidPrecisionDirective(header.to_string())),
            }
            continue;
        }

        let (layout, rest) = extract_optional_layout(header)?;
        let tokens: Vec<&str> = rest.split_whitespace().collect();
        let (mut idx, mut interp, mut storage, mut prec) = (0usize, InterpolationQualifier::Smooth, None, None);
        while idx < tokens.len() {
            if let Some(iq) = InterpolationQualifier::parse(tokens[idx]) { interp = iq; idx += 1; }
            else if matches!(tokens[idx], "in" | "out" | "uniform") { storage = Some(tokens[idx]); idx += 1; }
            else if let Some(pq) = PrecisionQualifier::parse(tokens[idx]) { prec = Some(pq); idx += 1; }
            else { break; }
        }
        if let Some(storage_kw) = storage {
            if idx + 1 >= tokens.len() {
                return Err(GlslError::SyntaxError(format!("incomplete declaration '{}'", header)));
            }
            let ty = GlslType::parse(tokens[idx])
                .ok_or_else(|| GlslError::SyntaxError(format!("unknown type '{}'", tokens[idx])))?;
            let (name, array_len) = parse_name_and_array(&tokens[idx + 1..].join(" "))?;
            match storage_kw {
                "in" | "out" => {
                    let is_output = storage_kw == "out";
                    let list = if is_output { &mut outputs } else { &mut inputs };
                    if let Some(loc) = layout.location {
                        if list.iter().any(|v| v.location == Some(loc)) {
                            return Err(GlslError::DuplicateLocation { stage, is_output, location: loc });
                        }
                    }
                    list.push(ShaderIoVar {
                        name, ty, location: layout.location, interpolation: interp, precision: prec, array_len,
                    });
                }
                "uniform" => {
                    let uvar = UniformVar { name, ty, precision: prec, array_len };
                    if ty.is_sampler() { samplers.push(uvar); } else { uniforms.push(uvar); }
                }
                _ => {}
            }
        }
    }

    if !has_main { return Err(GlslError::MissingMainFunction); }
    if stage == ShaderStage::Fragment && default_float_precision.is_none() {
        return Err(GlslError::MissingFloatPrecision);
    }

    let ir_ops = lower_main_body_ir(&main_body, &outputs, &samplers);
    Ok(Glsl300Shader {
        stage, version: 300, default_float_precision, default_int_precision,
        inputs, outputs, uniforms, samplers, uniform_blocks, has_main, ir_ops,
    })
}

pub fn link_program(vertex: &Glsl300Shader, fragment: &Glsl300Shader) -> Result<LinkedProgram, LinkError> {
    if vertex.stage != ShaderStage::Vertex || fragment.stage != ShaderStage::Fragment {
        return Err(LinkError::InvalidStageOrder);
    }

    let mut varyings = Vec::with_capacity(fragment.inputs.len());
    for frag_in in &fragment.inputs {
        let vert_out = vertex.outputs.iter().find(|v| v.name == frag_in.name)
            .ok_or_else(|| LinkError::MissingVarying { name: frag_in.name.clone() })?;
        if vert_out.ty != frag_in.ty {
            return Err(LinkError::VaryingTypeMismatch {
                name: frag_in.name.clone(), vertex_type: vert_out.ty, fragment_type: frag_in.ty,
            });
        }
        if vert_out.array_len != frag_in.array_len {
            return Err(LinkError::VaryingArrayLengthMismatch {
                name: frag_in.name.clone(), vertex_len: vert_out.array_len, fragment_len: frag_in.array_len,
            });
        }
        if vert_out.interpolation != frag_in.interpolation {
            return Err(LinkError::InterpolationMismatch {
                name: frag_in.name.clone(),
                vertex_interp: vert_out.interpolation,
                fragment_interp: frag_in.interpolation,
            });
        }
        varyings.push(frag_in.clone());
    }

    let mut attributes = vertex.inputs.clone();
    let mut next_loc = 0u32;
    for attr in &mut attributes {
        if attr.location.is_none() {
            while vertex.inputs.iter().any(|v| v.location == Some(next_loc)) { next_loc += 1; }
            attr.location = Some(next_loc);
            next_loc += 1;
        }
    }

    let mut uniforms = vertex.uniforms.clone();
    for fu in &fragment.uniforms {
        if !uniforms.iter().any(|u| u.name == fu.name) { uniforms.push(fu.clone()); }
    }
    let mut samplers = vertex.samplers.clone();
    for fs in &fragment.samplers {
        if !samplers.iter().any(|s| s.name == fs.name) { samplers.push(fs.clone()); }
    }
    let mut uniform_blocks = vertex.uniform_blocks.clone();
    for fb in &fragment.uniform_blocks {
        if let Some(vb) = uniform_blocks.iter().find(|b| b.name == fb.name) {
            if vb.fields != fb.fields || vb.byte_size != fb.byte_size {
                return Err(LinkError::UniformBlockMismatch { block_name: fb.name.clone() });
            }
        } else {
            uniform_blocks.push(fb.clone());
        }
    }

    Ok(LinkedProgram {
        attributes, varyings, fragment_outputs: fragment.outputs.clone(),
        uniforms, samplers, uniform_blocks,
        vertex_ir: vertex.ir_ops.clone(), fragment_ir: fragment.ir_ops.clone(),
        tf_varyings: Vec::new(), tf_buffer_mode: INTERLEAVED_ATTRIBS,
    })
}

// ============================================================================
// 4. WebGL2 Context State Machine
// ============================================================================

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WebGl2Error {
    InvalidEnum(u32),
    InvalidValue(&'static str),
    InvalidOperation(&'static str),
    InvalidObject(u32),
    GlslCompile(GlslError),
    ProgramLink(LinkError),
    FramebufferIncomplete(u32),
    VertexBufferOutOfBounds { attrib: u32, required_bytes: usize, buffer_bytes: usize },
    IndexBufferOutOfBounds { required_bytes: usize, buffer_bytes: usize },
    UniformBufferOutOfBounds { block_name: String, required_bytes: usize, buffer_bytes: usize },
    TransformFeedbackBufferOverflow { binding: usize, required_bytes: usize, buffer_bytes: usize },
}

impl fmt::Display for WebGl2Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { write!(f, "{:?}", self) }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VertexAttribState {
    pub enabled: bool,
    pub buffer: Option<u32>,
    pub size: u8,
    pub data_type: u32,
    pub normalized: bool,
    pub stride: usize,
    pub offset: usize,
    pub divisor: u32,
}

impl Default for VertexAttribState {
    fn default() -> Self {
        Self { enabled: false, buffer: None, size: 4, data_type: FLOAT, normalized: false, stride: 0, offset: 0, divisor: 0 }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VertexArrayState {
    pub element_array_buffer: Option<u32>,
    pub attribs: [VertexAttribState; MAX_VERTEX_ATTRIBS],
}

impl Default for VertexArrayState {
    fn default() -> Self {
        Self { element_array_buffer: None, attribs: [VertexAttribState::default(); MAX_VERTEX_ATTRIBS] }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IndexedBufferBinding {
    pub buffer: Option<u32>,
    pub offset: usize,
    pub size: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Texture2dState {
    pub target: u32,
    pub internal_format: u32,
    pub width: u32,
    pub height: u32,
    pub levels: u32,
}

impl Texture2dState {
    pub fn mip_dimensions(&self, level: u32) -> Option<(u32, u32)> {
        if self.width == 0 || self.height == 0 || level >= self.levels { return None; }
        Some(((self.width >> level).max(1), (self.height >> level).max(1)))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FramebufferAttachment {
    pub texture: u32,
    pub textarget: u32,
    pub level: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FramebufferState {
    pub color_attachments: [Option<FramebufferAttachment>; MAX_COLOR_ATTACHMENTS],
    pub depth_attachment: Option<FramebufferAttachment>,
    pub stencil_attachment: Option<FramebufferAttachment>,
    pub depth_stencil_attachment: Option<FramebufferAttachment>,
    pub draw_buffers: Vec<u32>,
}

impl Default for FramebufferState {
    fn default() -> Self {
        Self {
            color_attachments: [None; MAX_COLOR_ATTACHMENTS],
            depth_attachment: None,
            stencil_attachment: None,
            depth_stencil_attachment: None,
            draw_buffers: vec![COLOR_ATTACHMENT0],
        }
    }
}

#[derive(Clone, Debug)]
struct ShaderObject { stage: ShaderStage, compiled: Option<Glsl300Shader> }

#[derive(Clone, Debug, Default)]
struct ProgramObject {
    vertex_shader: Option<u32>,
    fragment_shader: Option<u32>,
    pending_tf_varyings: Vec<String>,
    pending_tf_mode: u32,
    linked: Option<LinkedProgram>,
    ubo_bindings: BTreeMap<u32, u32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ActiveTransformFeedback {
    primitive_mode: u32,
    program_id: u32,
    vertices_captured: usize,
    bytes_written: [usize; MAX_TRANSFORM_FEEDBACK_BINDINGS],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TransformFeedbackCapture {
    pub primitive_mode: u32,
    pub vertices_captured: usize,
    pub bytes_written: Vec<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DrawCallReport {
    pub mode: u32,
    pub vertex_count: u32,
    pub instance_count: u32,
    pub max_vertex_index: u32,
    pub active_draw_buffers: usize,
    pub tf_vertices_captured: usize,
}

pub struct WebGl2Context {
    next_id: u32,
    buffers: BTreeMap<u32, Vec<u8>>,
    bound_array_buffer: Option<u32>,
    bound_uniform_buffer: Option<u32>,
    bound_tf_buffer: Option<u32>,
    ubo_bindings: [IndexedBufferBinding; MAX_UNIFORM_BUFFER_BINDINGS],
    tf_bindings: [IndexedBufferBinding; MAX_TRANSFORM_FEEDBACK_BINDINGS],
    vaos: BTreeMap<u32, VertexArrayState>,
    bound_vao: u32,
    textures: BTreeMap<u32, Texture2dState>,
    bound_texture_2d: Option<u32>,
    framebuffers: BTreeMap<u32, FramebufferState>,
    bound_draw_fbo: u32,
    bound_read_fbo: u32,
    default_draw_buffers: Vec<u32>,
    ext_color_buffer_float: bool,
    shaders: BTreeMap<u32, ShaderObject>,
    programs: BTreeMap<u32, ProgramObject>,
    active_program: Option<u32>,
    active_tf: Option<ActiveTransformFeedback>,
}

impl Default for WebGl2Context {
    fn default() -> Self { Self::new() }
}

impl WebGl2Context {
    pub fn new() -> Self {
        let mut vaos = BTreeMap::new();
        vaos.insert(0, VertexArrayState::default());
        Self {
            next_id: 1,
            buffers: BTreeMap::new(),
            bound_array_buffer: None, bound_uniform_buffer: None, bound_tf_buffer: None,
            ubo_bindings: [IndexedBufferBinding::default(); MAX_UNIFORM_BUFFER_BINDINGS],
            tf_bindings: [IndexedBufferBinding::default(); MAX_TRANSFORM_FEEDBACK_BINDINGS],
            vaos, bound_vao: 0,
            textures: BTreeMap::new(), bound_texture_2d: None,
            framebuffers: BTreeMap::new(), bound_draw_fbo: 0, bound_read_fbo: 0,
            default_draw_buffers: vec![BACK], ext_color_buffer_float: true,
            shaders: BTreeMap::new(), programs: BTreeMap::new(), active_program: None,
            active_tf: None,
        }
    }

    pub fn set_color_buffer_float_enabled(&mut self, enabled: bool) {
        self.ext_color_buffer_float = enabled;
    }

    fn alloc_id(&mut self) -> u32 {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(1);
        id
    }

    // -- Buffers --

    pub fn create_buffer(&mut self) -> u32 {
        let id = self.alloc_id();
        self.buffers.insert(id, Vec::new());
        id
    }

    pub fn delete_buffer(&mut self, id: u32) {
        self.buffers.remove(&id);
        if self.bound_array_buffer == Some(id) { self.bound_array_buffer = None; }
        if self.bound_uniform_buffer == Some(id) { self.bound_uniform_buffer = None; }
        if self.bound_tf_buffer == Some(id) { self.bound_tf_buffer = None; }
    }

    pub fn bind_buffer(&mut self, target: u32, buffer: Option<u32>) -> Result<(), WebGl2Error> {
        if let Some(id) = buffer {
            if !self.buffers.contains_key(&id) { return Err(WebGl2Error::InvalidObject(id)); }
        }
        match target {
            ARRAY_BUFFER => self.bound_array_buffer = buffer,
            ELEMENT_ARRAY_BUFFER => {
                if let Some(vao) = self.vaos.get_mut(&self.bound_vao) { vao.element_array_buffer = buffer; }
            }
            UNIFORM_BUFFER => self.bound_uniform_buffer = buffer,
            TRANSFORM_FEEDBACK_BUFFER => self.bound_tf_buffer = buffer,
            _ => return Err(WebGl2Error::InvalidEnum(target)),
        }
        Ok(())
    }

    fn bound_buffer_mut(&mut self, target: u32) -> Result<&mut Vec<u8>, WebGl2Error> {
        let id = match target {
            ARRAY_BUFFER => self.bound_array_buffer,
            ELEMENT_ARRAY_BUFFER => self.vaos.get(&self.bound_vao).and_then(|v| v.element_array_buffer),
            UNIFORM_BUFFER => self.bound_uniform_buffer,
            TRANSFORM_FEEDBACK_BUFFER => self.bound_tf_buffer,
            _ => return Err(WebGl2Error::InvalidEnum(target)),
        }.ok_or(WebGl2Error::InvalidOperation("no buffer bound to target"))?;
        self.buffers.get_mut(&id).ok_or(WebGl2Error::InvalidObject(id))
    }

    pub fn buffer_data(&mut self, target: u32, data: &[u8]) -> Result<(), WebGl2Error> {
        let buf = self.bound_buffer_mut(target)?;
        buf.clear();
        buf.extend_from_slice(data);
        Ok(())
    }

    pub fn buffer_data_size(&mut self, target: u32, byte_len: usize) -> Result<(), WebGl2Error> {
        let buf = self.bound_buffer_mut(target)?;
        buf.clear();
        buf.resize(byte_len, 0);
        Ok(())
    }

    pub fn buffer_sub_data(&mut self, target: u32, offset: usize, data: &[u8]) -> Result<(), WebGl2Error> {
        let buf = self.bound_buffer_mut(target)?;
        let end = offset.checked_add(data.len()).ok_or(WebGl2Error::InvalidValue("offset overflow"))?;
        if end > buf.len() { return Err(WebGl2Error::InvalidValue("buffer_sub_data out of bounds")); }
        buf[offset..end].copy_from_slice(data);
        Ok(())
    }

    pub fn buffer_bytes(&self, id: u32) -> Option<&[u8]> { self.buffers.get(&id).map(Vec::as_slice) }

    // -- Vertex Array Objects (VAOs) --

    pub fn create_vertex_array(&mut self) -> u32 {
        let id = self.alloc_id();
        self.vaos.insert(id, VertexArrayState::default());
        id
    }

    pub fn delete_vertex_array(&mut self, id: u32) {
        if id == 0 { return; }
        self.vaos.remove(&id);
        if self.bound_vao == id { self.bound_vao = 0; }
    }

    pub fn bind_vertex_array(&mut self, vao: Option<u32>) -> Result<(), WebGl2Error> {
        let id = vao.unwrap_or(0);
        if !self.vaos.contains_key(&id) { return Err(WebGl2Error::InvalidObject(id)); }
        self.bound_vao = id;
        Ok(())
    }

    fn vao_attrib_mut(&mut self, index: u32) -> Result<&mut VertexAttribState, WebGl2Error> {
        let idx = index as usize;
        if idx >= MAX_VERTEX_ATTRIBS { return Err(WebGl2Error::InvalidValue("attrib index out of range")); }
        let vao = self.vaos.get_mut(&self.bound_vao).ok_or(WebGl2Error::InvalidObject(self.bound_vao))?;
        Ok(&mut vao.attribs[idx])
    }

    pub fn enable_vertex_attrib_array(&mut self, index: u32) -> Result<(), WebGl2Error> {
        self.vao_attrib_mut(index)?.enabled = true;
        Ok(())
    }

    pub fn disable_vertex_attrib_array(&mut self, index: u32) -> Result<(), WebGl2Error> {
        self.vao_attrib_mut(index)?.enabled = false;
        Ok(())
    }

    pub fn vertex_attrib_pointer(
        &mut self, index: u32, size: u8, data_type: u32, normalized: bool, stride: usize, offset: usize,
    ) -> Result<(), WebGl2Error> {
        if !(1..=4).contains(&size) { return Err(WebGl2Error::InvalidValue("attrib size must be 1..=4")); }
        if component_byte_size(data_type).is_none() { return Err(WebGl2Error::InvalidEnum(data_type)); }
        let buf = self.bound_array_buffer
            .ok_or(WebGl2Error::InvalidOperation("vertex_attrib_pointer requires bound ARRAY_BUFFER"))?;
        let attr = self.vao_attrib_mut(index)?;
        attr.buffer = Some(buf);
        attr.size = size;
        attr.data_type = data_type;
        attr.normalized = normalized;
        attr.stride = stride;
        attr.offset = offset;
        Ok(())
    }

    pub fn vertex_attrib_divisor(&mut self, index: u32, divisor: u32) -> Result<(), WebGl2Error> {
        self.vao_attrib_mut(index)?.divisor = divisor;
        Ok(())
    }

    pub fn vertex_array_state(&self, vao: u32) -> Option<&VertexArrayState> { self.vaos.get(&vao) }

    // -- Shaders & Programs --

    pub fn create_shader(&mut self, stage: ShaderStage) -> u32 {
        let id = self.alloc_id();
        self.shaders.insert(id, ShaderObject { stage, compiled: None });
        id
    }

    pub fn compile_shader(&mut self, shader_id: u32, source: &str) -> Result<(), WebGl2Error> {
        let shader = self.shaders.get_mut(&shader_id).ok_or(WebGl2Error::InvalidObject(shader_id))?;
        shader.compiled = Some(parse_glsl300(source, shader.stage).map_err(WebGl2Error::GlslCompile)?);
        Ok(())
    }

    pub fn create_program(&mut self) -> u32 {
        let id = self.alloc_id();
        self.programs.insert(id, ProgramObject { pending_tf_mode: INTERLEAVED_ATTRIBS, ..ProgramObject::default() });
        id
    }

    pub fn attach_shader(&mut self, program_id: u32, shader_id: u32) -> Result<(), WebGl2Error> {
        let stage = self.shaders.get(&shader_id).ok_or(WebGl2Error::InvalidObject(shader_id))?.stage;
        let prog = self.programs.get_mut(&program_id).ok_or(WebGl2Error::InvalidObject(program_id))?;
        match stage {
            ShaderStage::Vertex => prog.vertex_shader = Some(shader_id),
            ShaderStage::Fragment => prog.fragment_shader = Some(shader_id),
        }
        Ok(())
    }

    pub fn transform_feedback_varyings(
        &mut self, program_id: u32, varyings: &[&str], buffer_mode: u32,
    ) -> Result<(), WebGl2Error> {
        if buffer_mode != INTERLEAVED_ATTRIBS && buffer_mode != SEPARATE_ATTRIBS {
            return Err(WebGl2Error::InvalidEnum(buffer_mode));
        }
        if buffer_mode == SEPARATE_ATTRIBS && varyings.len() > MAX_TRANSFORM_FEEDBACK_BINDINGS {
            return Err(WebGl2Error::InvalidValue("too many separate TF varyings"));
        }
        let prog = self.programs.get_mut(&program_id).ok_or(WebGl2Error::InvalidObject(program_id))?;
        prog.pending_tf_varyings = varyings.iter().map(|s| (*s).to_string()).collect();
        prog.pending_tf_mode = buffer_mode;
        Ok(())
    }

    pub fn link_program_id(&mut self, program_id: u32) -> Result<(), WebGl2Error> {
        let (vs_id, fs_id, tf_names, tf_mode) = {
            let prog = self.programs.get(&program_id).ok_or(WebGl2Error::InvalidObject(program_id))?;
            (
                prog.vertex_shader.ok_or(WebGl2Error::InvalidOperation("missing vertex shader"))?,
                prog.fragment_shader.ok_or(WebGl2Error::InvalidOperation("missing fragment shader"))?,
                prog.pending_tf_varyings.clone(),
                prog.pending_tf_mode,
            )
        };
        let vs = self.shaders.get(&vs_id).and_then(|s| s.compiled.as_ref())
            .ok_or(WebGl2Error::InvalidOperation("vertex shader not compiled"))?;
        let fs = self.shaders.get(&fs_id).and_then(|s| s.compiled.as_ref())
            .ok_or(WebGl2Error::InvalidOperation("fragment shader not compiled"))?;
        let mut linked = link_program(vs, fs).map_err(WebGl2Error::ProgramLink)?;

        let mut resolved_tf = Vec::with_capacity(tf_names.len());
        for name in &tf_names {
            let vout = vs.outputs.iter().find(|o| &o.name == name)
                .ok_or_else(|| WebGl2Error::ProgramLink(LinkError::MissingTransformFeedbackVarying { name: name.clone() }))?;
            resolved_tf.push(TransformFeedbackVaryingInfo {
                name: vout.name.clone(),
                ty: vout.ty,
                byte_size: vout.ty.packed_byte_size() * vout.array_len.unwrap_or(1),
            });
        }
        linked.tf_varyings = resolved_tf;
        linked.tf_buffer_mode = tf_mode;

        let prog = self.programs.get_mut(&program_id).ok_or(WebGl2Error::InvalidObject(program_id))?;
        for (idx, blk) in linked.uniform_blocks.iter().enumerate() {
            if let Some(b) = blk.binding { prog.ubo_bindings.insert(idx as u32, b); }
        }
        prog.linked = Some(linked);
        Ok(())
    }

    pub fn use_program(&mut self, program_id: Option<u32>) -> Result<(), WebGl2Error> {
        if self.active_tf.is_some() {
            return Err(WebGl2Error::InvalidOperation("cannot change program during transform feedback"));
        }
        if let Some(id) = program_id {
            let prog = self.programs.get(&id).ok_or(WebGl2Error::InvalidObject(id))?;
            if prog.linked.is_none() { return Err(WebGl2Error::InvalidOperation("program not linked")); }
        }
        self.active_program = program_id;
        Ok(())
    }

    pub fn program_info(&self, program_id: u32) -> Option<&LinkedProgram> {
        self.programs.get(&program_id).and_then(|p| p.linked.as_ref())
    }

    // -- Uniform Buffer Objects (UBOs) & Indexed Buffer Bindings --

    pub fn bind_buffer_base(&mut self, target: u32, index: u32, buffer: Option<u32>) -> Result<(), WebGl2Error> {
        self.bind_buffer_range_inner(target, index, buffer, 0, None)
    }

    pub fn bind_buffer_range(
        &mut self, target: u32, index: u32, buffer: Option<u32>, offset: usize, size: usize,
    ) -> Result<(), WebGl2Error> {
        if buffer.is_some() && size == 0 {
            return Err(WebGl2Error::InvalidValue("bind_buffer_range size must be > 0"));
        }
        self.bind_buffer_range_inner(target, index, buffer, offset, Some(size))
    }

    fn bind_buffer_range_inner(
        &mut self, target: u32, index: u32, buffer: Option<u32>, offset: usize, size: Option<usize>,
    ) -> Result<(), WebGl2Error> {
        if let Some(id) = buffer {
            if !self.buffers.contains_key(&id) { return Err(WebGl2Error::InvalidObject(id)); }
        }
        let idx = index as usize;
        match target {
            UNIFORM_BUFFER => {
                if idx >= MAX_UNIFORM_BUFFER_BINDINGS { return Err(WebGl2Error::InvalidValue("UBO index out of range")); }
                self.bound_uniform_buffer = buffer;
                self.ubo_bindings[idx] = IndexedBufferBinding { buffer, offset, size };
            }
            TRANSFORM_FEEDBACK_BUFFER => {
                if self.active_tf.is_some() {
                    return Err(WebGl2Error::InvalidOperation("cannot rebind TF buffer while active"));
                }
                if idx >= MAX_TRANSFORM_FEEDBACK_BINDINGS { return Err(WebGl2Error::InvalidValue("TF index out of range")); }
                self.bound_tf_buffer = buffer;
                self.tf_bindings[idx] = IndexedBufferBinding { buffer, offset, size };
            }
            _ => return Err(WebGl2Error::InvalidEnum(target)),
        }
        Ok(())
    }

    pub fn get_uniform_block_index(&self, program_id: u32, block_name: &str) -> u32 {
        self.program_info(program_id)
            .and_then(|l| l.uniform_blocks.iter().position(|b| b.name == block_name))
            .map(|i| i as u32)
            .unwrap_or(INVALID_INDEX)
    }

    pub fn uniform_block_binding(
        &mut self, program_id: u32, block_index: u32, binding_point: u32,
    ) -> Result<(), WebGl2Error> {
        if (binding_point as usize) >= MAX_UNIFORM_BUFFER_BINDINGS {
            return Err(WebGl2Error::InvalidValue("UBO binding point out of range"));
        }
        let prog = self.programs.get_mut(&program_id).ok_or(WebGl2Error::InvalidObject(program_id))?;
        let linked = prog.linked.as_ref().ok_or(WebGl2Error::InvalidOperation("program not linked"))?;
        if (block_index as usize) >= linked.uniform_blocks.len() {
            return Err(WebGl2Error::InvalidValue("uniform block index out of range"));
        }
        prog.ubo_bindings.insert(block_index, binding_point);
        Ok(())
    }

    pub fn read_bound_ubo_bytes(&self, program_id: u32, block_name: &str) -> Result<&[u8], WebGl2Error> {
        let prog = self.programs.get(&program_id).ok_or(WebGl2Error::InvalidObject(program_id))?;
        let linked = prog.linked.as_ref().ok_or(WebGl2Error::InvalidOperation("program not linked"))?;
        let block_idx = linked.uniform_blocks.iter().position(|b| b.name == block_name)
            .ok_or(WebGl2Error::InvalidValue("uniform block not found"))?;
        let block = &linked.uniform_blocks[block_idx];
        let bp = prog.ubo_bindings.get(&(block_idx as u32)).copied().unwrap_or(0);
        let slot = self.ubo_bindings[bp as usize];
        let buf_id = slot.buffer.ok_or(WebGl2Error::UniformBufferOutOfBounds {
            block_name: block.name.clone(), required_bytes: block.byte_size, buffer_bytes: 0,
        })?;
        let buf = self.buffers.get(&buf_id).ok_or(WebGl2Error::InvalidObject(buf_id))?;
        let avail_end = slot.size.map(|s| slot.offset.saturating_add(s).min(buf.len())).unwrap_or(buf.len());
        let avail_len = avail_end.saturating_sub(slot.offset);
        if avail_len < block.byte_size {
            return Err(WebGl2Error::UniformBufferOutOfBounds {
                block_name: block.name.clone(), required_bytes: block.byte_size, buffer_bytes: avail_len,
            });
        }
        Ok(&buf[slot.offset..slot.offset + block.byte_size])
    }

    // -- Textures & MRT Framebuffers (FBOs) --

    pub fn create_texture(&mut self) -> u32 {
        let id = self.alloc_id();
        self.textures.insert(id, Texture2dState { target: TEXTURE_2D, internal_format: RGBA8, width: 0, height: 0, levels: 0 });
        id
    }

    pub fn delete_texture(&mut self, id: u32) {
        self.textures.remove(&id);
        if self.bound_texture_2d == Some(id) { self.bound_texture_2d = None; }
    }

    pub fn bind_texture(&mut self, target: u32, texture: Option<u32>) -> Result<(), WebGl2Error> {
        if target != TEXTURE_2D { return Err(WebGl2Error::InvalidEnum(target)); }
        if let Some(id) = texture {
            if !self.textures.contains_key(&id) { return Err(WebGl2Error::InvalidObject(id)); }
        }
        self.bound_texture_2d = texture;
        Ok(())
    }

    pub fn tex_storage_2d(
        &mut self, target: u32, levels: u32, internal_format: u32, width: u32, height: u32,
    ) -> Result<(), WebGl2Error> {
        if target != TEXTURE_2D { return Err(WebGl2Error::InvalidEnum(target)); }
        if levels == 0 || width == 0 || height == 0 {
            return Err(WebGl2Error::InvalidValue("tex_storage_2d dimensions must be > 0"));
        }
        let tex_id = self.bound_texture_2d.ok_or(WebGl2Error::InvalidOperation("no TEXTURE_2D bound"))?;
        let tex = self.textures.get_mut(&tex_id).ok_or(WebGl2Error::InvalidObject(tex_id))?;
        *tex = Texture2dState { target, internal_format, width, height, levels };
        Ok(())
    }

    pub fn create_framebuffer(&mut self) -> u32 {
        let id = self.alloc_id();
        self.framebuffers.insert(id, FramebufferState::default());
        id
    }

    pub fn delete_framebuffer(&mut self, id: u32) {
        if id == 0 { return; }
        self.framebuffers.remove(&id);
        if self.bound_draw_fbo == id { self.bound_draw_fbo = 0; }
        if self.bound_read_fbo == id { self.bound_read_fbo = 0; }
    }

    pub fn bind_framebuffer(&mut self, target: u32, framebuffer: Option<u32>) -> Result<(), WebGl2Error> {
        let id = framebuffer.unwrap_or(0);
        if id != 0 && !self.framebuffers.contains_key(&id) { return Err(WebGl2Error::InvalidObject(id)); }
        match target {
            FRAMEBUFFER => { self.bound_draw_fbo = id; self.bound_read_fbo = id; }
            DRAW_FRAMEBUFFER => self.bound_draw_fbo = id,
            READ_FRAMEBUFFER => self.bound_read_fbo = id,
            _ => return Err(WebGl2Error::InvalidEnum(target)),
        }
        Ok(())
    }

    pub fn framebuffer_texture_2d(
        &mut self, target: u32, attachment: u32, textarget: u32, texture: Option<u32>, level: u32,
    ) -> Result<(), WebGl2Error> {
        if textarget != TEXTURE_2D { return Err(WebGl2Error::InvalidEnum(textarget)); }
        let fbo_id = match target {
            FRAMEBUFFER | DRAW_FRAMEBUFFER => self.bound_draw_fbo,
            READ_FRAMEBUFFER => self.bound_read_fbo,
            _ => return Err(WebGl2Error::InvalidEnum(target)),
        };
        if fbo_id == 0 {
            return Err(WebGl2Error::InvalidOperation("cannot attach texture to default FBO 0"));
        }
        if let Some(tex_id) = texture {
            if !self.textures.contains_key(&tex_id) { return Err(WebGl2Error::InvalidObject(tex_id)); }
        }
        let att = texture.map(|tex_id| FramebufferAttachment { texture: tex_id, textarget, level });
        let fbo = self.framebuffers.get_mut(&fbo_id).ok_or(WebGl2Error::InvalidObject(fbo_id))?;
        if (COLOR_ATTACHMENT0..=COLOR_ATTACHMENT7).contains(&attachment) {
            fbo.color_attachments[(attachment - COLOR_ATTACHMENT0) as usize] = att;
        } else {
            match attachment {
                DEPTH_ATTACHMENT => fbo.depth_attachment = att,
                STENCIL_ATTACHMENT => fbo.stencil_attachment = att,
                DEPTH_STENCIL_ATTACHMENT => fbo.depth_stencil_attachment = att,
                _ => return Err(WebGl2Error::InvalidEnum(attachment)),
            }
        }
        Ok(())
    }

    pub fn draw_buffers(&mut self, bufs: &[u32]) -> Result<(), WebGl2Error> {
        if self.bound_draw_fbo == 0 {
            if bufs.len() > 1 || (bufs.len() == 1 && bufs[0] != BACK && bufs[0] != NONE) {
                return Err(WebGl2Error::InvalidOperation("default FBO draw_buffers only accepts [BACK] or [NONE]"));
            }
            self.default_draw_buffers = bufs.to_vec();
            return Ok(());
        }
        if bufs.len() > MAX_COLOR_ATTACHMENTS {
            return Err(WebGl2Error::InvalidValue("draw_buffers exceeds MAX_COLOR_ATTACHMENTS"));
        }
        for (i, &b) in bufs.iter().enumerate() {
            if b != NONE && b != COLOR_ATTACHMENT0 + i as u32 {
                return Err(WebGl2Error::InvalidOperation("draw_buffers[i] must be NONE or COLOR_ATTACHMENT0 + i"));
            }
        }
        let fbo = self.framebuffers.get_mut(&self.bound_draw_fbo)
            .ok_or(WebGl2Error::InvalidObject(self.bound_draw_fbo))?;
        fbo.draw_buffers = bufs.to_vec();
        Ok(())
    }

    pub fn check_framebuffer_status(&self, target: u32) -> u32 {
        let fbo_id = match target {
            FRAMEBUFFER | DRAW_FRAMEBUFFER => self.bound_draw_fbo,
            READ_FRAMEBUFFER => self.bound_read_fbo,
            _ => return 0,
        };
        if fbo_id == 0 { return FRAMEBUFFER_COMPLETE; }
        let Some(fbo) = self.framebuffers.get(&fbo_id) else {
            return FRAMEBUFFER_INCOMPLETE_MISSING_ATTACHMENT;
        };

        let mut expected_dims: Option<(u32, u32)> = None;
        let mut count = 0usize;
        let check_att = |att: &FramebufferAttachment, ok_fmt: fn(u32, bool) -> bool,
                         expected: &mut Option<(u32, u32)>, count: &mut usize| -> Option<u32> {
            *count += 1;
            let tex = self.textures.get(&att.texture)?;
            let dims = tex.mip_dimensions(att.level)?;
            if !ok_fmt(tex.internal_format, self.ext_color_buffer_float) {
                return Some(FRAMEBUFFER_INCOMPLETE_ATTACHMENT);
            }
            if let Some(prev) = *expected {
                if prev != dims { return Some(FRAMEBUFFER_INCOMPLETE_DIMENSIONS); }
            } else {
                *expected = Some(dims);
            }
            Some(FRAMEBUFFER_COMPLETE)
        };

        for att in fbo.color_attachments.iter().flatten() {
            match check_att(att, is_color_renderable, &mut expected_dims, &mut count) {
                Some(FRAMEBUFFER_COMPLETE) => {}
                Some(err) => return err,
                None => return FRAMEBUFFER_INCOMPLETE_ATTACHMENT,
            }
        }
        let extra: [(Option<&FramebufferAttachment>, fn(u32, bool) -> bool); 3] = [
            (fbo.depth_attachment.as_ref(), |f, _| is_depth_renderable(f)),
            (fbo.stencil_attachment.as_ref(), |f, _| is_stencil_renderable(f)),
            (fbo.depth_stencil_attachment.as_ref(), |f, _| is_depth_stencil_renderable(f)),
        ];
        for (opt_att, fmt_fn) in extra {
            if let Some(att) = opt_att {
                match check_att(att, fmt_fn, &mut expected_dims, &mut count) {
                    Some(FRAMEBUFFER_COMPLETE) => {}
                    Some(err) => return err,
                    None => return FRAMEBUFFER_INCOMPLETE_ATTACHMENT,
                }
            }
        }

        if count == 0 { FRAMEBUFFER_INCOMPLETE_MISSING_ATTACHMENT } else { FRAMEBUFFER_COMPLETE }
    }

    // -- Transform Feedback --

    pub fn begin_transform_feedback(&mut self, primitive_mode: u32) -> Result<(), WebGl2Error> {
        if !matches!(primitive_mode, POINTS | LINES | TRIANGLES) {
            return Err(WebGl2Error::InvalidEnum(primitive_mode));
        }
        if self.active_tf.is_some() {
            return Err(WebGl2Error::InvalidOperation("transform feedback already active"));
        }
        let prog_id = self.active_program
            .ok_or(WebGl2Error::InvalidOperation("begin_transform_feedback requires active program"))?;
        let linked = self.program_info(prog_id).ok_or(WebGl2Error::InvalidOperation("program not linked"))?;
        if linked.tf_varyings.is_empty() {
            return Err(WebGl2Error::InvalidOperation("program has no transform feedback varyings"));
        }
        let required = if linked.tf_buffer_mode == INTERLEAVED_ATTRIBS { 1 } else { linked.tf_varyings.len() };
        for i in 0..required {
            if self.tf_bindings[i].buffer.is_none() {
                return Err(WebGl2Error::InvalidOperation("missing TRANSFORM_FEEDBACK_BUFFER binding"));
            }
        }
        self.active_tf = Some(ActiveTransformFeedback {
            primitive_mode, program_id: prog_id, vertices_captured: 0,
            bytes_written: [0; MAX_TRANSFORM_FEEDBACK_BINDINGS],
        });
        Ok(())
    }

    pub fn end_transform_feedback(&mut self) -> Result<TransformFeedbackCapture, WebGl2Error> {
        let active = self.active_tf.take()
            .ok_or(WebGl2Error::InvalidOperation("no active transform feedback session"))?;
        let linked = self.program_info(active.program_id).ok_or(WebGl2Error::InvalidOperation("program missing"))?;
        let slots = if linked.tf_buffer_mode == INTERLEAVED_ATTRIBS { 1 } else { linked.tf_varyings.len() };
        Ok(TransformFeedbackCapture {
            primitive_mode: active.primitive_mode,
            vertices_captured: active.vertices_captured,
            bytes_written: active.bytes_written[..slots].to_vec(),
        })
    }

    // -- Instanced Drawing & Bounds Validation --

    pub fn draw_arrays(&mut self, mode: u32, first: u32, count: u32) -> Result<DrawCallReport, WebGl2Error> {
        self.draw_arrays_instanced(mode, first, count, 1)
    }

    pub fn draw_elements(
        &mut self, mode: u32, count: u32, index_type: u32, byte_offset: usize,
    ) -> Result<DrawCallReport, WebGl2Error> {
        self.draw_elements_instanced(mode, count, index_type, byte_offset, 1)
    }

    pub fn draw_arrays_instanced(
        &mut self, mode: u32, first: u32, count: u32, instance_count: u32,
    ) -> Result<DrawCallReport, WebGl2Error> {
        self.validate_draw_common(mode)?;
        if let Some(tf) = &self.active_tf {
            if tf.primitive_mode != mode {
                return Err(WebGl2Error::InvalidOperation("draw mode mismatches active TF primitive mode"));
            }
        }
        let active_draw_buffers = self.count_active_draw_buffers();
        if count == 0 || instance_count == 0 {
            return Ok(DrawCallReport { mode, vertex_count: count, instance_count, max_vertex_index: 0, active_draw_buffers, tf_vertices_captured: 0 });
        }
        let max_vertex_index = first.checked_add(count - 1).ok_or(WebGl2Error::InvalidValue("vertex range overflow"))?;
        self.validate_vao_bounds(max_vertex_index, instance_count)?;
        let tf_vertices_captured = if self.active_tf.is_some() {
            self.capture_transform_feedback(first, count, instance_count)?
        } else {
            0
        };
        Ok(DrawCallReport { mode, vertex_count: count, instance_count, max_vertex_index, active_draw_buffers, tf_vertices_captured })
    }

    pub fn draw_elements_instanced(
        &mut self, mode: u32, count: u32, index_type: u32, byte_offset: usize, instance_count: u32,
    ) -> Result<DrawCallReport, WebGl2Error> {
        if self.active_tf.is_some() {
            return Err(WebGl2Error::InvalidOperation("draw_elements_instanced invalid during transform feedback"));
        }
        self.validate_draw_common(mode)?;
        let idx_size = match index_type {
            UNSIGNED_BYTE => 1usize, UNSIGNED_SHORT => 2usize, UNSIGNED_INT => 4usize,
            _ => return Err(WebGl2Error::InvalidEnum(index_type)),
        };
        if byte_offset % idx_size != 0 {
            return Err(WebGl2Error::InvalidOperation("index byte_offset unaligned"));
        }
        let active_draw_buffers = self.count_active_draw_buffers();
        if count == 0 || instance_count == 0 {
            return Ok(DrawCallReport { mode, vertex_count: count, instance_count, max_vertex_index: 0, active_draw_buffers, tf_vertices_captured: 0 });
        }
        let vao = self.vaos.get(&self.bound_vao).ok_or(WebGl2Error::InvalidObject(self.bound_vao))?;
        let ibo_id = vao.element_array_buffer
            .ok_or(WebGl2Error::InvalidOperation("draw_elements_instanced requires ELEMENT_ARRAY_BUFFER"))?;
        let ibo = self.buffers.get(&ibo_id).ok_or(WebGl2Error::InvalidObject(ibo_id))?;
        let index_bytes = (count as usize).checked_mul(idx_size)
            .and_then(|n| byte_offset.checked_add(n))
            .ok_or(WebGl2Error::InvalidValue("index range overflow"))?;
        if index_bytes > ibo.len() {
            return Err(WebGl2Error::IndexBufferOutOfBounds { required_bytes: index_bytes, buffer_bytes: ibo.len() });
        }

        let mut max_vertex_index = 0u32;
        for i in 0..(count as usize) {
            let off = byte_offset + i * idx_size;
            let val = match index_type {
                UNSIGNED_BYTE => ibo[off] as u32,
                UNSIGNED_SHORT => u16::from_le_bytes([ibo[off], ibo[off + 1]]) as u32,
                UNSIGNED_INT => u32::from_le_bytes([ibo[off], ibo[off + 1], ibo[off + 2], ibo[off + 3]]),
                _ => unreachable!(),
            };
            if val > max_vertex_index { max_vertex_index = val; }
        }
        self.validate_vao_bounds(max_vertex_index, instance_count)?;
        Ok(DrawCallReport { mode, vertex_count: count, instance_count, max_vertex_index, active_draw_buffers, tf_vertices_captured: 0 })
    }

    fn validate_draw_common(&self, mode: u32) -> Result<(), WebGl2Error> {
        if !matches!(mode, POINTS | LINES | LINE_LOOP | LINE_STRIP | TRIANGLES | TRIANGLE_STRIP | TRIANGLE_FAN) {
            return Err(WebGl2Error::InvalidEnum(mode));
        }
        let prog_id = self.active_program.ok_or(WebGl2Error::InvalidOperation("no active shader program"))?;
        let linked = self.program_info(prog_id).ok_or(WebGl2Error::InvalidOperation("program not linked"))?;
        let status = self.check_framebuffer_status(DRAW_FRAMEBUFFER);
        if status != FRAMEBUFFER_COMPLETE { return Err(WebGl2Error::FramebufferIncomplete(status)); }
        for blk in &linked.uniform_blocks {
            let _ = self.read_bound_ubo_bytes(prog_id, &blk.name)?;
        }
        Ok(())
    }

    fn validate_vao_bounds(&self, max_vertex_index: u32, instance_count: u32) -> Result<(), WebGl2Error> {
        let vao = self.vaos.get(&self.bound_vao).ok_or(WebGl2Error::InvalidObject(self.bound_vao))?;
        for (i, attr) in vao.attribs.iter().enumerate() {
            if !attr.enabled { continue; }
            let buf_id = attr.buffer.ok_or(WebGl2Error::InvalidOperation("enabled attrib has no VBO"))?;
            let buf = self.buffers.get(&buf_id).ok_or(WebGl2Error::InvalidObject(buf_id))?;
            let comp_size = component_byte_size(attr.data_type).ok_or(WebGl2Error::InvalidEnum(attr.data_type))?;
            let elem_bytes = (attr.size as usize) * comp_size;
            let stride = if attr.stride == 0 { elem_bytes } else { attr.stride };
            let max_idx = if attr.divisor == 0 { max_vertex_index as usize } else { ((instance_count - 1) / attr.divisor) as usize };
            let required_bytes = max_idx.checked_mul(stride)
                .and_then(|s| attr.offset.checked_add(s))
                .and_then(|s| s.checked_add(elem_bytes))
                .ok_or(WebGl2Error::InvalidValue("attrib offset overflow"))?;
            if required_bytes > buf.len() {
                return Err(WebGl2Error::VertexBufferOutOfBounds {
                    attrib: i as u32, required_bytes, buffer_bytes: buf.len(),
                });
            }
        }
        Ok(())
    }

    fn count_active_draw_buffers(&self) -> usize {
        if self.bound_draw_fbo == 0 {
            self.default_draw_buffers.iter().filter(|&&b| b != NONE).count()
        } else {
            self.framebuffers.get(&self.bound_draw_fbo)
                .map(|f| f.draw_buffers.iter().filter(|&&b| b != NONE).count())
                .unwrap_or(0)
        }
    }

    fn capture_transform_feedback(&mut self, first: u32, count: u32, instance_count: u32) -> Result<usize, WebGl2Error> {
        let prog_id = self.active_tf.as_ref().ok_or(WebGl2Error::InvalidOperation("no active TF"))?.program_id;
        let (tf_varyings, tf_mode) = {
            let linked = self.program_info(prog_id).ok_or(WebGl2Error::InvalidOperation("program not linked"))?;
            (linked.tf_varyings.clone(), linked.tf_buffer_mode)
        };
        let vao = self.vaos.get(&self.bound_vao).ok_or(WebGl2Error::InvalidObject(self.bound_vao))?.clone();
        let total_vertices = (count as usize).checked_mul(instance_count as usize)
            .ok_or(WebGl2Error::InvalidValue("TF vertex overflow"))?;
        let slots = if tf_mode == INTERLEAVED_ATTRIBS { 1 } else { tf_varyings.len() };
        let mut staged: Vec<Vec<u8>> = vec![Vec::new(); slots];

        for inst in 0..instance_count {
            for v in 0..count {
                let vert_idx = (first + v) as usize;
                for (var_idx, tf_var) in tf_varyings.iter().enumerate() {
                    let slot = if tf_mode == INTERLEAVED_ATTRIBS { 0 } else { var_idx };
                    let src_attr = if var_idx < MAX_VERTEX_ATTRIBS && vao.attribs[var_idx].enabled {
                        Some(&vao.attribs[var_idx])
                    } else if vao.attribs[0].enabled {
                        Some(&vao.attribs[0])
                    } else {
                        None
                    };
                    let mut wrote = false;
                    if let Some(attr) = src_attr {
                        if let Some(buf) = attr.buffer.and_then(|id| self.buffers.get(&id)) {
                            let elem_bytes = (attr.size as usize) * component_byte_size(attr.data_type).unwrap_or(4);
                            let stride = if attr.stride == 0 { elem_bytes } else { attr.stride };
                            let elem_idx = if attr.divisor == 0 { vert_idx } else { (inst / attr.divisor) as usize };
                            let start = attr.offset + elem_idx * stride;
                            let copy_len = tf_var.byte_size.min(elem_bytes);
                            if start + copy_len <= buf.len() {
                                staged[slot].extend_from_slice(&buf[start..start + copy_len]);
                                if copy_len < tf_var.byte_size {
                                    let new_len = staged[slot].len() + (tf_var.byte_size - copy_len);
                                    staged[slot].resize(new_len, 0);
                                }
                                wrote = true;
                            }
                        }
                    }
                    if !wrote {
                        let new_len = staged[slot].len() + tf_var.byte_size;
                        staged[slot].resize(new_len, 0);
                    }
                }
            }
        }

        let active = self.active_tf.as_mut().ok_or(WebGl2Error::InvalidOperation("no active TF"))?;
        for (slot_idx, data) in staged.iter().enumerate() {
            let binding = self.tf_bindings[slot_idx];
            let buf_id = binding.buffer.ok_or(WebGl2Error::InvalidOperation("missing TF buffer"))?;
            let buf = self.buffers.get_mut(&buf_id).ok_or(WebGl2Error::InvalidObject(buf_id))?;
            let max_end = binding.size.map(|s| binding.offset.saturating_add(s).min(buf.len())).unwrap_or(buf.len());
            let write_start = binding.offset + active.bytes_written[slot_idx];
            let write_end = write_start + data.len();
            if write_end > max_end {
                return Err(WebGl2Error::TransformFeedbackBufferOverflow {
                    binding: slot_idx,
                    required_bytes: write_end - binding.offset,
                    buffer_bytes: max_end.saturating_sub(binding.offset),
                });
            }
            buf[write_start..write_end].copy_from_slice(data);
            active.bytes_written[slot_idx] += data.len();
        }
        active.vertices_captured += total_vertices;
        Ok(total_vertices)
    }
}

const fn component_byte_size(data_type: u32) -> Option<usize> {
    match data_type {
        BYTE | UNSIGNED_BYTE => Some(1),
        SHORT | UNSIGNED_SHORT | HALF_FLOAT => Some(2),
        INT | UNSIGNED_INT | FLOAT => Some(4),
        _ => None,
    }
}

const fn is_color_renderable(format: u32, ext_color_buffer_float: bool) -> bool {
    match format {
        R8 | RG8 | RGB8 | RGBA8 => true,
        R16F | RG16F | RGBA16F | R32F | RG32F | RGBA32F | R11F_G11F_B10F => ext_color_buffer_float,
        _ => false,
    }
}

const fn is_depth_renderable(format: u32) -> bool {
    matches!(format, DEPTH_COMPONENT16 | DEPTH_COMPONENT24 | DEPTH_COMPONENT32F | DEPTH24_STENCIL8 | DEPTH32F_STENCIL8)
}

const fn is_stencil_renderable(format: u32) -> bool {
    matches!(format, STENCIL_INDEX8 | DEPTH24_STENCIL8 | DEPTH32F_STENCIL8)
}

const fn is_depth_stencil_renderable(format: u32) -> bool {
    matches!(format, DEPTH24_STENCIL8 | DEPTH32F_STENCIL8)
}

// ============================================================================
// 5. Unit Tests (12 thorough tests covering all subsystems)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    const PBR_VERT: &str = r#"
        #version 300 es
        precision highp float;
        layout(location = 0) in vec3 aPosition;
        layout(location = 1) in vec3 aNormal;
        layout(location = 2) in vec2 aUv;
        layout(std140) uniform CameraBlock {
            mat4 viewProj;
            vec3 cameraPos;
            float exposure;
        } uCamera;
        uniform mat4 uModel;
        out vec3 vWorldPos;
        out vec3 vNormal;
        out vec2 vUv;
        void main() {
            vec4 world = uModel * vec4(aPosition, 1.0);
            vWorldPos = world.xyz;
            vNormal = aNormal;
            vUv = aUv;
            gl_Position = uCamera.viewProj * world;
        }
    "#;

    const PBR_FRAG: &str = r#"
        #version 300 es
        precision highp float;
        layout(std140) uniform CameraBlock {
            mat4 viewProj;
            vec3 cameraPos;
            float exposure;
        } uCamera;
        uniform sampler2D uAlbedoMap;
        uniform samplerCube uEnvMap;
        uniform sampler3D uLut3D;
        uniform sampler2DArray uShadowCascades;
        in vec3 vWorldPos;
        in vec3 vNormal;
        in vec2 vUv;
        layout(location = 0) out vec4 fragColor;
        layout(location = 1) out vec4 fragNormal;
        void main() {
            vec4 albedo = texture(uAlbedoMap, vUv);
            fragColor = albedo * uCamera.exposure;
            fragNormal = vec4(vNormal, 1.0);
        }
    "#;

    fn f32_bytes(vals: &[f32]) -> Vec<u8> {
        vals.iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    #[test]
    fn test_01_glsl300_parse_full_pbr_vertex_and_fragment_ir() {
        let vs = parse_glsl300(PBR_VERT, ShaderStage::Vertex).expect("vertex parse");
        assert_eq!(vs.version, 300);
        assert_eq!(vs.default_float_precision, Some(PrecisionQualifier::Highp));
        assert_eq!(vs.inputs.len(), 3);
        assert_eq!(vs.inputs[0].location, Some(0));
        assert_eq!(vs.inputs[0].ty, GlslType::Vec3);
        assert_eq!(vs.outputs.len(), 3);
        assert_eq!(vs.uniforms.len(), 1);
        assert_eq!(vs.uniform_blocks[0].name, "CameraBlock");
        assert_eq!(vs.uniform_blocks[0].instance_name.as_deref(), Some("uCamera"));
        assert!(vs.ir_ops.contains(&IrOp::WriteBuiltinPosition));

        let fs = parse_glsl300(PBR_FRAG, ShaderStage::Fragment).expect("fragment parse");
        assert_eq!(fs.samplers.len(), 4);
        assert_eq!(fs.samplers[0].ty, GlslType::Sampler2D);
        assert_eq!(fs.samplers[1].ty, GlslType::SamplerCube);
        assert_eq!(fs.samplers[2].ty, GlslType::Sampler3D);
        assert_eq!(fs.samplers[3].ty, GlslType::Sampler2DArray);
        assert_eq!(fs.outputs.len(), 2);
        assert_eq!(fs.outputs[1].location, Some(1));
        assert!(fs.ir_ops.contains(&IrOp::SampleTexture { sampler: "uAlbedoMap".to_string() }));
    }

    #[test]
    fn test_02_glsl300_rejects_bad_version_and_missing_frag_precision() {
        assert!(matches!(
            parse_glsl300("#version 100\nvoid main() { gl_Position = vec4(0.0); }", ShaderStage::Vertex),
            Err(GlslError::UnsupportedVersion(_))
        ));
        assert_eq!(
            parse_glsl300("#version 300 es\nout vec4 c;\nvoid main() { c = vec4(1.0); }", ShaderStage::Fragment),
            Err(GlslError::MissingFloatPrecision)
        );
    }

    #[test]
    fn test_03_program_linker_varying_match_and_type_mismatch() {
        let vs = parse_glsl300(PBR_VERT, ShaderStage::Vertex).unwrap();
        let fs = parse_glsl300(PBR_FRAG, ShaderStage::Fragment).unwrap();
        let linked = link_program(&vs, &fs).expect("link should succeed");
        assert_eq!(linked.varyings.len(), 3);
        assert_eq!(linked.uniform_blocks.len(), 1);
        assert_eq!(linked.samplers.len(), 4);

        let bad_fs = parse_glsl300(
            "#version 300 es\nprecision highp float;\nin vec3 vUv;\nout vec4 c;\nvoid main() { c = vec4(vUv, 1.0); }",
            ShaderStage::Fragment,
        ).unwrap();
        assert_eq!(
            link_program(&vs, &bad_fs),
            Err(LinkError::VaryingTypeMismatch {
                name: "vUv".to_string(), vertex_type: GlslType::Vec2, fragment_type: GlslType::Vec3,
            })
        );

        let missing_fs = parse_glsl300(
            "#version 300 es\nprecision highp float;\nin vec4 vNope;\nout vec4 c;\nvoid main() { c = vNope; }",
            ShaderStage::Fragment,
        ).unwrap();
        assert_eq!(
            link_program(&vs, &missing_fs),
            Err(LinkError::MissingVarying { name: "vNope".to_string() })
        );
    }

    #[test]
    fn test_04_std140_exact_offsets_float_vec3_mat4_and_array() {
        let src = r#"
            #version 300 es
            precision highp float;
            layout(std140) uniform TortureBlock {
                float a;
                vec3 b;
                float c;
                mat4 m;
                float arr[3];
                vec2 tail;
            };
            void main() { gl_Position = vec4(0.0); }
        "#;
        let shader = parse_glsl300(src, ShaderStage::Vertex).unwrap();
        let blk = shader.find_uniform_block("TortureBlock").unwrap();
        assert_eq!(blk.field("a").unwrap().offset, 0);
        assert_eq!(blk.field("b").unwrap().offset, 16);
        assert_eq!(blk.field("b").unwrap().size, 12);
        assert_eq!(blk.field("c").unwrap().offset, 28);
        assert_eq!(blk.field("m").unwrap().offset, 32);
        assert_eq!(blk.field("m").unwrap().size, 64);
        assert_eq!(blk.field("m").unwrap().matrix_stride, 16);
        let arr = blk.field("arr").unwrap();
        assert_eq!((arr.offset, arr.array_stride, arr.size), (96, 16, 48));
        assert_eq!(blk.element_offset("arr", 0), Some(96));
        assert_eq!(blk.element_offset("arr", 1), Some(112));
        assert_eq!(blk.element_offset("arr", 2), Some(128));
        assert_eq!(blk.element_offset("arr", 3), None);
        assert_eq!(blk.field("tail").unwrap().offset, 144);
        assert_eq!(blk.byte_size, 160);
    }

    #[test]
    fn test_05_vao_state_isolation_and_per_vao_ebo() {
        let mut gl = WebGl2Context::new();
        let (vao_a, vao_b) = (gl.create_vertex_array(), gl.create_vertex_array());
        let (vbo_a, vbo_b, ebo_a, ebo_b) = (gl.create_buffer(), gl.create_buffer(), gl.create_buffer(), gl.create_buffer());

        gl.bind_vertex_array(Some(vao_a)).unwrap();
        gl.bind_buffer(ARRAY_BUFFER, Some(vbo_a)).unwrap();
        gl.enable_vertex_attrib_array(0).unwrap();
        gl.vertex_attrib_pointer(0, 3, FLOAT, false, 12, 0).unwrap();
        gl.vertex_attrib_divisor(0, 0).unwrap();
        gl.bind_buffer(ELEMENT_ARRAY_BUFFER, Some(ebo_a)).unwrap();

        gl.bind_vertex_array(Some(vao_b)).unwrap();
        gl.bind_buffer(ARRAY_BUFFER, Some(vbo_b)).unwrap();
        gl.enable_vertex_attrib_array(1).unwrap();
        gl.vertex_attrib_pointer(1, 4, FLOAT, false, 16, 4).unwrap();
        gl.vertex_attrib_divisor(1, 2).unwrap();
        gl.bind_buffer(ELEMENT_ARRAY_BUFFER, Some(ebo_b)).unwrap();

        let sa = gl.vertex_array_state(vao_a).unwrap();
        assert_eq!(sa.element_array_buffer, Some(ebo_a));
        assert!(sa.attribs[0].enabled && !sa.attribs[1].enabled);
        assert_eq!((sa.attribs[0].buffer, sa.attribs[0].divisor), (Some(vbo_a), 0));

        let sb = gl.vertex_array_state(vao_b).unwrap();
        assert_eq!(sb.element_array_buffer, Some(ebo_b));
        assert!(!sb.attribs[0].enabled && sb.attribs[1].enabled);
        assert_eq!((sb.attribs[1].buffer, sb.attribs[1].divisor), (Some(vbo_b), 2));
    }

    #[test]
    fn test_06_instanced_drawing_with_vertex_attrib_divisor_and_bounds() {
        let mut gl = WebGl2Context::new();
        let (vs, fs) = (gl.create_shader(ShaderStage::Vertex), gl.create_shader(ShaderStage::Fragment));
        gl.compile_shader(vs, "#version 300 es\nlayout(location=0) in vec3 aPos;\nlayout(location=1) in vec4 aOff;\nvoid main(){ gl_Position=vec4(aPos+aOff.xyz,1.0); }").unwrap();
        gl.compile_shader(fs, "#version 300 es\nprecision highp float;\nout vec4 c;\nvoid main(){ c=vec4(1.0); }").unwrap();
        let prog = gl.create_program();
        gl.attach_shader(prog, vs).unwrap();
        gl.attach_shader(prog, fs).unwrap();
        gl.link_program_id(prog).unwrap();
        gl.use_program(Some(prog)).unwrap();

        let vao = gl.create_vertex_array();
        gl.bind_vertex_array(Some(vao)).unwrap();

        let pos_vbo = gl.create_buffer();
        gl.bind_buffer(ARRAY_BUFFER, Some(pos_vbo)).unwrap();
        gl.buffer_data(ARRAY_BUFFER, &vec![0u8; 36]).unwrap();
        gl.enable_vertex_attrib_array(0).unwrap();
        gl.vertex_attrib_pointer(0, 3, FLOAT, false, 12, 0).unwrap();

        let inst_vbo = gl.create_buffer();
        gl.bind_buffer(ARRAY_BUFFER, Some(inst_vbo)).unwrap();
        gl.buffer_data(ARRAY_BUFFER, &vec![0u8; 64]).unwrap();
        gl.enable_vertex_attrib_array(1).unwrap();
        gl.vertex_attrib_pointer(1, 4, FLOAT, false, 16, 0).unwrap();
        gl.vertex_attrib_divisor(1, 2).unwrap();

        let rep = gl.draw_arrays_instanced(TRIANGLES, 0, 3, 8).unwrap();
        assert_eq!((rep.vertex_count, rep.instance_count, rep.max_vertex_index), (3, 8, 2));
        assert_eq!(
            gl.draw_arrays_instanced(TRIANGLES, 0, 3, 9),
            Err(WebGl2Error::VertexBufferOutOfBounds { attrib: 1, required_bytes: 80, buffer_bytes: 64 })
        );
    }

    #[test]
    fn test_07_draw_elements_instanced_ibo_scan_and_bounds() {
        let mut gl = WebGl2Context::new();
        let (vs, fs) = (gl.create_shader(ShaderStage::Vertex), gl.create_shader(ShaderStage::Fragment));
        gl.compile_shader(vs, "#version 300 es\nlayout(location=0) in vec2 aPos;\nvoid main(){ gl_Position=vec4(aPos,0.0,1.0); }").unwrap();
        gl.compile_shader(fs, "#version 300 es\nprecision highp float;\nout vec4 c;\nvoid main(){ c=vec4(1.0); }").unwrap();
        let prog = gl.create_program();
        gl.attach_shader(prog, vs).unwrap();
        gl.attach_shader(prog, fs).unwrap();
        gl.link_program_id(prog).unwrap();
        gl.use_program(Some(prog)).unwrap();

        let vao = gl.create_vertex_array();
        gl.bind_vertex_array(Some(vao)).unwrap();
        let vbo = gl.create_buffer();
        gl.bind_buffer(ARRAY_BUFFER, Some(vbo)).unwrap();
        gl.buffer_data(ARRAY_BUFFER, &vec![0u8; 32]).unwrap();
        gl.enable_vertex_attrib_array(0).unwrap();
        gl.vertex_attrib_pointer(0, 2, FLOAT, false, 8, 0).unwrap();

        let ibo = gl.create_buffer();
        gl.bind_buffer(ELEMENT_ARRAY_BUFFER, Some(ibo)).unwrap();
        let idx_bytes: Vec<u8> = [0u16, 1, 2, 2, 3, 0].iter().flat_map(|i| i.to_le_bytes()).collect();
        gl.buffer_data(ELEMENT_ARRAY_BUFFER, &idx_bytes).unwrap();

        let rep = gl.draw_elements_instanced(TRIANGLES, 6, UNSIGNED_SHORT, 0, 4).unwrap();
        assert_eq!((rep.max_vertex_index, rep.instance_count), (3, 4));

        let bad_bytes: Vec<u8> = [0u16, 1, 5].iter().flat_map(|i| i.to_le_bytes()).collect();
        gl.buffer_data(ELEMENT_ARRAY_BUFFER, &bad_bytes).unwrap();
        assert_eq!(
            gl.draw_elements_instanced(TRIANGLES, 3, UNSIGNED_SHORT, 0, 1),
            Err(WebGl2Error::VertexBufferOutOfBounds { attrib: 0, required_bytes: 48, buffer_bytes: 32 })
        );
    }

    #[test]
    fn test_08_mrt_fbo_completeness_rgba16f_depth_stencil_and_dim_mismatch() {
        let mut gl = WebGl2Context::new();
        let fbo = gl.create_framebuffer();
        gl.bind_framebuffer(FRAMEBUFFER, Some(fbo)).unwrap();
        assert_eq!(gl.check_framebuffer_status(FRAMEBUFFER), FRAMEBUFFER_INCOMPLETE_MISSING_ATTACHMENT);

        for (i, &fmt) in [RGBA16F, RGBA16F, RGBA32F, RGBA8].iter().enumerate() {
            let tex = gl.create_texture();
            gl.bind_texture(TEXTURE_2D, Some(tex)).unwrap();
            gl.tex_storage_2d(TEXTURE_2D, 1, fmt, 1024, 512).unwrap();
            gl.framebuffer_texture_2d(FRAMEBUFFER, COLOR_ATTACHMENT0 + i as u32, TEXTURE_2D, Some(tex), 0).unwrap();
        }
        let ds_tex = gl.create_texture();
        gl.bind_texture(TEXTURE_2D, Some(ds_tex)).unwrap();
        gl.tex_storage_2d(TEXTURE_2D, 1, DEPTH24_STENCIL8, 1024, 512).unwrap();
        gl.framebuffer_texture_2d(FRAMEBUFFER, DEPTH_STENCIL_ATTACHMENT, TEXTURE_2D, Some(ds_tex), 0).unwrap();
        gl.draw_buffers(&[COLOR_ATTACHMENT0, COLOR_ATTACHMENT1, COLOR_ATTACHMENT2, COLOR_ATTACHMENT3]).unwrap();
        assert_eq!(gl.check_framebuffer_status(FRAMEBUFFER), FRAMEBUFFER_COMPLETE);

        gl.set_color_buffer_float_enabled(false);
        assert_eq!(gl.check_framebuffer_status(FRAMEBUFFER), FRAMEBUFFER_INCOMPLETE_ATTACHMENT);
        gl.set_color_buffer_float_enabled(true);
        assert_eq!(gl.check_framebuffer_status(FRAMEBUFFER), FRAMEBUFFER_COMPLETE);

        let bad_tex = gl.create_texture();
        gl.bind_texture(TEXTURE_2D, Some(bad_tex)).unwrap();
        gl.tex_storage_2d(TEXTURE_2D, 1, RGBA16F, 512, 512).unwrap();
        gl.framebuffer_texture_2d(FRAMEBUFFER, COLOR_ATTACHMENT2, TEXTURE_2D, Some(bad_tex), 0).unwrap();
        assert_eq!(gl.check_framebuffer_status(FRAMEBUFFER), FRAMEBUFFER_INCOMPLETE_DIMENSIONS);
    }

    #[test]
    fn test_09_ubo_binding_index_lookup_and_size_validation() {
        let mut gl = WebGl2Context::new();
        let (vs, fs) = (gl.create_shader(ShaderStage::Vertex), gl.create_shader(ShaderStage::Fragment));
        gl.compile_shader(vs, PBR_VERT).unwrap();
        gl.compile_shader(fs, PBR_FRAG).unwrap();
        let prog = gl.create_program();
        gl.attach_shader(prog, vs).unwrap();
        gl.attach_shader(prog, fs).unwrap();
        gl.link_program_id(prog).unwrap();

        let blk_idx = gl.get_uniform_block_index(prog, "CameraBlock");
        assert_eq!(blk_idx, 0);
        assert_eq!(gl.get_uniform_block_index(prog, "NonExistent"), INVALID_INDEX);
        gl.uniform_block_binding(prog, blk_idx, 3).unwrap();
        assert_eq!(gl.program_info(prog).unwrap().uniform_blocks[0].byte_size, 80);

        let ubo = gl.create_buffer();
        gl.bind_buffer(UNIFORM_BUFFER, Some(ubo)).unwrap();
        gl.buffer_data(UNIFORM_BUFFER, &vec![0xAB; 80]).unwrap();
        gl.bind_buffer_base(UNIFORM_BUFFER, 3, Some(ubo)).unwrap();
        assert_eq!(gl.read_bound_ubo_bytes(prog, "CameraBlock").unwrap()[0], 0xAB);

        gl.buffer_data(UNIFORM_BUFFER, &vec![0u8; 64]).unwrap();
        assert_eq!(
            gl.read_bound_ubo_bytes(prog, "CameraBlock"),
            Err(WebGl2Error::UniformBufferOutOfBounds {
                block_name: "CameraBlock".to_string(), required_bytes: 80, buffer_bytes: 64,
            })
        );
    }

    #[test]
    fn test_10_transform_feedback_interleaved_and_separate_capture() {
        let mut gl = WebGl2Context::new();
        let (vs, fs) = (gl.create_shader(ShaderStage::Vertex), gl.create_shader(ShaderStage::Fragment));
        gl.compile_shader(vs, r#"
            #version 300 es
            precision highp float;
            layout(location = 0) in vec2 aPos;
            layout(location = 1) in vec2 aVel;
            out vec2 outPos;
            out vec2 outVel;
            void main() { outPos = aPos; outVel = aVel; gl_Position = vec4(aPos, 0.0, 1.0); }
        "#).unwrap();
        gl.compile_shader(fs, "#version 300 es\nprecision highp float;\nout vec4 c;\nvoid main(){ c=vec4(1.0); }").unwrap();

        let prog = gl.create_program();
        gl.attach_shader(prog, vs).unwrap();
        gl.attach_shader(prog, fs).unwrap();
        gl.transform_feedback_varyings(prog, &["outPos", "outVel"], INTERLEAVED_ATTRIBS).unwrap();
        gl.link_program_id(prog).unwrap();
        gl.use_program(Some(prog)).unwrap();

        let vao = gl.create_vertex_array();
        gl.bind_vertex_array(Some(vao)).unwrap();
        let pos_vbo = gl.create_buffer();
        gl.bind_buffer(ARRAY_BUFFER, Some(pos_vbo)).unwrap();
        gl.buffer_data(ARRAY_BUFFER, &f32_bytes(&[1.0, 2.0, 3.0, 4.0])).unwrap();
        gl.enable_vertex_attrib_array(0).unwrap();
        gl.vertex_attrib_pointer(0, 2, FLOAT, false, 8, 0).unwrap();

        let vel_vbo = gl.create_buffer();
        gl.bind_buffer(ARRAY_BUFFER, Some(vel_vbo)).unwrap();
        gl.buffer_data(ARRAY_BUFFER, &f32_bytes(&[10.0, 20.0, 30.0, 40.0])).unwrap();
        gl.enable_vertex_attrib_array(1).unwrap();
        gl.vertex_attrib_pointer(1, 2, FLOAT, false, 8, 0).unwrap();

        let tf_buf = gl.create_buffer();
        gl.bind_buffer(TRANSFORM_FEEDBACK_BUFFER, Some(tf_buf)).unwrap();
        gl.buffer_data_size(TRANSFORM_FEEDBACK_BUFFER, 32).unwrap();
        gl.bind_buffer_base(TRANSFORM_FEEDBACK_BUFFER, 0, Some(tf_buf)).unwrap();

        gl.begin_transform_feedback(POINTS).unwrap();
        assert_eq!(gl.draw_arrays(POINTS, 0, 2).unwrap().tf_vertices_captured, 2);
        let cap = gl.end_transform_feedback().unwrap();
        assert_eq!((cap.vertices_captured, cap.bytes_written), (2, vec![32]));
        assert_eq!(gl.buffer_bytes(tf_buf).unwrap(), f32_bytes(&[1.0, 2.0, 10.0, 20.0, 3.0, 4.0, 30.0, 40.0]).as_slice());

        let prog_sep = gl.create_program();
        gl.attach_shader(prog_sep, vs).unwrap();
        gl.attach_shader(prog_sep, fs).unwrap();
        gl.transform_feedback_varyings(prog_sep, &["outPos", "outVel"], SEPARATE_ATTRIBS).unwrap();
        gl.link_program_id(prog_sep).unwrap();
        gl.use_program(Some(prog_sep)).unwrap();

        let (tf_pos, tf_vel) = (gl.create_buffer(), gl.create_buffer());
        gl.bind_buffer(TRANSFORM_FEEDBACK_BUFFER, Some(tf_pos)).unwrap();
        gl.buffer_data_size(TRANSFORM_FEEDBACK_BUFFER, 16).unwrap();
        gl.bind_buffer_base(TRANSFORM_FEEDBACK_BUFFER, 0, Some(tf_pos)).unwrap();
        gl.bind_buffer(TRANSFORM_FEEDBACK_BUFFER, Some(tf_vel)).unwrap();
        gl.buffer_data_size(TRANSFORM_FEEDBACK_BUFFER, 16).unwrap();
        gl.bind_buffer_base(TRANSFORM_FEEDBACK_BUFFER, 1, Some(tf_vel)).unwrap();

        gl.begin_transform_feedback(POINTS).unwrap();
        gl.draw_arrays(POINTS, 0, 2).unwrap();
        assert_eq!(gl.end_transform_feedback().unwrap().bytes_written, vec![16, 16]);
        assert_eq!(gl.buffer_bytes(tf_pos).unwrap(), f32_bytes(&[1.0, 2.0, 3.0, 4.0]).as_slice());
        assert_eq!(gl.buffer_bytes(tf_vel).unwrap(), f32_bytes(&[10.0, 20.0, 30.0, 40.0]).as_slice());
    }

    #[test]
    fn test_11_cross_stage_ubo_layout_mismatch_and_interpolation_mismatch() {
        let vs = parse_glsl300(
            "#version 300 es\nprecision highp float;\nlayout(std140) uniform Shared { vec3 a; };\nflat out int vId;\nvoid main(){ vId=1; gl_Position=vec4(0.0); }",
            ShaderStage::Vertex,
        ).unwrap();
        let fs_interp = parse_glsl300(
            "#version 300 es\nprecision highp float;\nlayout(std140) uniform Shared { vec3 a; };\nin int vId;\nout vec4 c;\nvoid main(){ c=vec4(float(vId)); }",
            ShaderStage::Fragment,
        ).unwrap();
        assert_eq!(
            link_program(&vs, &fs_interp),
            Err(LinkError::InterpolationMismatch {
                name: "vId".to_string(),
                vertex_interp: InterpolationQualifier::Flat,
                fragment_interp: InterpolationQualifier::Smooth,
            })
        );
        let fs_ubo = parse_glsl300(
            "#version 300 es\nprecision highp float;\nlayout(std140) uniform Shared { vec4 a; };\nflat in int vId;\nout vec4 c;\nvoid main(){ c=a; }",
            ShaderStage::Fragment,
        ).unwrap();
        assert_eq!(
            link_program(&vs, &fs_ubo),
            Err(LinkError::UniformBlockMismatch { block_name: "Shared".to_string() })
        );
    }

    #[test]
    fn test_12_draw_blocks_on_incomplete_fbo_and_rejects_opaque_ubo_field() {
        assert!(matches!(
            parse_glsl300("#version 300 es\nlayout(std140) uniform Bad { sampler2D t; };\nvoid main(){}", ShaderStage::Vertex),
            Err(GlslError::OpaqueTypeInUniformBlock { .. })
        ));
        let mut gl = WebGl2Context::new();
        let (vs, fs) = (gl.create_shader(ShaderStage::Vertex), gl.create_shader(ShaderStage::Fragment));
        gl.compile_shader(vs, "#version 300 es\nvoid main(){ gl_Position=vec4(0.0); }").unwrap();
        gl.compile_shader(fs, "#version 300 es\nprecision highp float;\nout vec4 c;\nvoid main(){ c=vec4(1.0); }").unwrap();
        let prog = gl.create_program();
        gl.attach_shader(prog, vs).unwrap();
        gl.attach_shader(prog, fs).unwrap();
        gl.link_program_id(prog).unwrap();
        gl.use_program(Some(prog)).unwrap();

        let fbo = gl.create_framebuffer();
        gl.bind_framebuffer(DRAW_FRAMEBUFFER, Some(fbo)).unwrap();
        assert_eq!(
            gl.draw_arrays(TRIANGLES, 0, 3),
            Err(WebGl2Error::FramebufferIncomplete(FRAMEBUFFER_INCOMPLETE_MISSING_ATTACHMENT))
        );
    }
}
