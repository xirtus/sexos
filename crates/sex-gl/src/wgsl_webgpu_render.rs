// SPDX-License-Identifier: GPL-3.0-only
//! WGSL Shader Parser/Validator & WebGPU Render + Compute Pipeline
//! (`#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, zero external deps).
//!
//! - **WGSL Lexer, Parser & Binding Validator** ([`WgslModule`], [`parse_wgsl`],
//!   [`ShaderStage`], [`WgslBinding`], [`WgslStructLayout`]): parses `@group`/`@binding`
//!   resource vars, `struct` declarations with WGSL alignment/stride rules (`vec3` 16-byte
//!   align / 12-byte size), `@vertex`/`@fragment`/`@compute @workgroup_size(x,y,z)`,
//!   and validates duplicate bindings and workgroup limits (`<= 256` invocations).
//! - **WebGPU Device, Bind Groups & Pipelines** ([`GpuDevice`], [`GpuBindGroupLayout`],
//!   [`GpuBindGroup`], [`GpuRenderPipeline`], [`GpuComputePipeline`]): validates shader
//!   binding compatibility, vertex layouts, depth/stencil, alpha blending, MSAA (`1 | 4`),
//!   and texture formats (`Bgra8UnormSrgb`, `Rgba16Float`, `Depth24PlusStencil8`).
//! - **Command Encoder & Passes** ([`GpuCommandEncoder`], [`GpuRenderPassEncoder`],
//!   [`GpuComputePassEncoder`], [`SexDisplaySurfacePresent`]): encodes draw/indexed/indirect
//!   and compute dispatch commands, plus zero-copy swapchain presentation, with
//!   deterministic bounds verification and telemetry in [`GpuDevice::submit_and_execute`].

#![forbid(unsafe_code)]

#[cfg(test)]
extern crate alloc;

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::fmt;

// ============================================================================
// 1. Constants & Limits
// ============================================================================

pub const MAX_COMPUTE_INVOCATIONS_PER_WORKGROUP: u32 = 256;
pub const MAX_COMPUTE_WORKGROUP_SIZE_X: u32 = 256;
pub const MAX_COMPUTE_WORKGROUP_SIZE_Y: u32 = 256;
pub const MAX_COMPUTE_WORKGROUP_SIZE_Z: u32 = 64;
pub const MAX_COMPUTE_WORKGROUPS_PER_DIMENSION: u32 = 65_535;
pub const MAX_BIND_GROUPS: usize = 4;
pub const MAX_VERTEX_BUFFERS: usize = 8;
pub const MIN_UNIFORM_BUFFER_OFFSET_ALIGNMENT: u64 = 256;
pub const MIN_STORAGE_BUFFER_OFFSET_ALIGNMENT: u64 = 256;

// ============================================================================
// 2. WGSL Types, AST, Layout & Errors
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ShaderStage {
    Vertex,
    Fragment,
    Compute,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ShaderStageFlags(u8);

impl ShaderStageFlags {
    pub const NONE: Self = Self(0);
    pub const VERTEX: Self = Self(1 << 0);
    pub const FRAGMENT: Self = Self(1 << 1);
    pub const COMPUTE: Self = Self(1 << 2);
    pub const VERTEX_FRAGMENT: Self = Self((1 << 0) | (1 << 1));
    pub const ALL: Self = Self((1 << 0) | (1 << 1) | (1 << 2));

    pub const fn from_stage(stage: ShaderStage) -> Self {
        match stage {
            ShaderStage::Vertex => Self::VERTEX,
            ShaderStage::Fragment => Self::FRAGMENT,
            ShaderStage::Compute => Self::COMPUTE,
        }
    }
    pub const fn union(self, other: Self) -> Self { Self(self.0 | other.0) }
    pub const fn contains(self, other: Self) -> bool { (self.0 & other.0) == other.0 }
    pub const fn is_empty(self) -> bool { self.0 == 0 }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WgslAddressSpace { Uniform, Storage, Handle }

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WgslAccessMode { Read, ReadWrite }

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WgslScalar { F32, F16, U32, I32, Bool }

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WgslType {
    Scalar(WgslScalar),
    Atomic(WgslScalar),
    Vec2(WgslScalar),
    Vec3(WgslScalar),
    Vec4(WgslScalar),
    Mat2x2(WgslScalar),
    Mat3x3(WgslScalar),
    Mat4x4(WgslScalar),
    Array { element: Box<WgslType>, count: Option<u32> },
    Texture2d(WgslScalar),
    TextureCube(WgslScalar),
    TextureDepth2d,
    Sampler,
    SamplerComparison,
    Struct(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WgslTypeLayout {
    pub align: u32,
    pub size: u32,
    pub is_runtime_sized: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WgslStructField {
    pub name: String,
    pub ty: WgslType,
    pub offset: u32,
    pub size: u32,
    pub align: u32,
    pub location: Option<u32>,
    pub builtin: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WgslStructLayout {
    pub name: String,
    pub fields: Vec<WgslStructField>,
    pub align: u32,
    pub size: u32,
    pub has_runtime_sized_array: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WgslBinding {
    pub group: u32,
    pub binding: u32,
    pub name: String,
    pub address_space: WgslAddressSpace,
    pub access_mode: WgslAccessMode,
    pub ty: WgslType,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WgslEntryPoint {
    pub name: String,
    pub stage: ShaderStage,
    pub workgroup_size: Option<[u32; 3]>,
    pub input_locations: Vec<u32>,
    pub output_locations: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WgslModule {
    pub structs: BTreeMap<String, WgslStructLayout>,
    pub bindings: Vec<WgslBinding>,
    pub entry_points: Vec<WgslEntryPoint>,
}

impl WgslModule {
    pub fn find_entry_point(&self, name: &str, stage: ShaderStage) -> Option<&WgslEntryPoint> {
        self.entry_points.iter().find(|ep| ep.name == name && ep.stage == stage)
    }

    pub fn struct_layout(&self, name: &str) -> Option<&WgslStructLayout> {
        self.structs.get(name)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WgslError {
    UnexpectedChar { ch: char, offset: usize },
    UnexpectedToken { expected: String, found: String },
    UnexpectedEof,
    InvalidInteger(String),
    UnknownType(String),
    DuplicateStruct(String),
    DuplicateBinding { group: u32, binding: u32 },
    DuplicateEntryPoint(String),
    MissingWorkgroupSize(String),
    WorkgroupSizeOnNonCompute(String),
    WorkgroupLimitExceeded {
        entry_point: String,
        x: u32,
        y: u32,
        z: u32,
        invocations: u64,
        max_invocations: u32,
    },
    InvalidWorkgroupDimension { entry_point: String, x: u32, y: u32, z: u32 },
    RuntimeArrayNotLast { struct_name: String, field_name: String },
    LayoutOverflow(String),
}

impl fmt::Display for WgslError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self)
    }
}

// ============================================================================
// 3. WGSL Alignment & Layout Engine (WGSL §13.4.3)
// ============================================================================

#[inline]
fn round_up(align: u32, value: u32) -> Option<u32> {
    if align <= 1 { return Some(value); }
    let rem = value % align;
    if rem == 0 { Some(value) } else { value.checked_add(align - rem) }
}

fn scalar_size(s: WgslScalar) -> u32 {
    match s {
        WgslScalar::F16 => 2,
        WgslScalar::F32 | WgslScalar::U32 | WgslScalar::I32 | WgslScalar::Bool => 4,
    }
}

/// Compute WGSL alignment and byte size (`vec3<f32>` => align 16, size 12).
pub fn compute_wgsl_type_layout(
    ty: &WgslType,
    structs: &BTreeMap<String, WgslStructLayout>,
) -> Result<WgslTypeLayout, WgslError> {
    let fixed = |align, size| Ok(WgslTypeLayout { align, size, is_runtime_sized: false });
    match ty {
        WgslType::Scalar(s) | WgslType::Atomic(s) => { let sz = scalar_size(*s); fixed(sz, sz) }
        WgslType::Vec2(s) => { let sz = scalar_size(*s) * 2; fixed(sz, sz) }
        WgslType::Vec3(s) => { let e = scalar_size(*s); fixed(e * 4, e * 3) }
        WgslType::Vec4(s) => { let sz = scalar_size(*s) * 4; fixed(sz, sz) }
        WgslType::Mat2x2(s) => { let ca = scalar_size(*s) * 2; fixed(ca, ca * 2) }
        WgslType::Mat3x3(s) => { let ca = scalar_size(*s) * 4; fixed(ca, ca * 3) }
        WgslType::Mat4x4(s) => { let ca = scalar_size(*s) * 4; fixed(ca, ca * 4) }
        WgslType::Array { element, count } => {
            let el = compute_wgsl_type_layout(element, structs)?;
            let stride = round_up(el.align, el.size)
                .ok_or_else(|| WgslError::LayoutOverflow("array stride".into()))?;
            match count {
                Some(n) => {
                    let total = stride.checked_mul(*n)
                        .ok_or_else(|| WgslError::LayoutOverflow("array size".into()))?;
                    fixed(el.align, total)
                }
                None => Ok(WgslTypeLayout { align: el.align, size: 0, is_runtime_sized: true }),
            }
        }
        WgslType::Struct(name) => {
            let st = structs.get(name).ok_or_else(|| WgslError::UnknownType(name.clone()))?;
            Ok(WgslTypeLayout { align: st.align, size: st.size, is_runtime_sized: st.has_runtime_sized_array })
        }
        WgslType::Texture2d(_) | WgslType::TextureCube(_) | WgslType::TextureDepth2d
        | WgslType::Sampler | WgslType::SamplerComparison => fixed(1, 0),
    }
}

// ============================================================================
// 4. WGSL Lexer & Recursive-Descent Parser
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Ident(String),
    Int(u32),
    At, LParen, RParen, LBrace, RBrace, LAngle, RAngle,
    Colon, Semicolon, Comma, Arrow, Other(char),
}

fn lex_wgsl(src: &str) -> Result<Vec<Token>, WgslError> {
    let bytes = src.as_bytes();
    let len = bytes.len();
    let (mut i, mut tokens) = (0, Vec::new());

    while i < len {
        let b = bytes[i];
        if b.is_ascii_whitespace() { i += 1; continue; }
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            i += 2;
            while i < len && bytes[i] != b'\n' { i += 1; }
            continue;
        }
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            i += 2;
            let mut depth = 1u32;
            while i < len && depth > 0 {
                if bytes[i] == b'/' && i + 1 < len && bytes[i + 1] == b'*' { depth += 1; i += 2; }
                else if bytes[i] == b'*' && i + 1 < len && bytes[i + 1] == b'/' { depth -= 1; i += 2; }
                else { i += 1; }
            }
            if depth != 0 { return Err(WgslError::UnexpectedEof); }
            continue;
        }
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            i += 1;
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') { i += 1; }
            tokens.push(Token::Ident(core::str::from_utf8(&bytes[start..i]).unwrap_or("").into()));
            continue;
        }
        if b.is_ascii_digit() {
            let start = i;
            if b == b'0' && i + 1 < len && matches!(bytes[i + 1], b'x' | b'X') {
                i += 2;
                let hs = i;
                while i < len && bytes[i].is_ascii_hexdigit() { i += 1; }
                let s = core::str::from_utf8(&bytes[hs..i]).unwrap_or("");
                let val = u32::from_str_radix(s, 16).map_err(|_| WgslError::InvalidInteger(s.into()))?;
                if i < len && matches!(bytes[i], b'u' | b'i') { i += 1; }
                tokens.push(Token::Int(val));
            } else {
                while i < len && bytes[i].is_ascii_digit() { i += 1; }
                if i < len && bytes[i] == b'.' {
                    i += 1;
                    while i < len && bytes[i].is_ascii_digit() { i += 1; }
                    if i < len && matches!(bytes[i], b'f' | b'h') { i += 1; }
                    tokens.push(Token::Other('0'));
                    continue;
                }
                let s = core::str::from_utf8(&bytes[start..i]).unwrap_or("");
                let val = s.parse::<u32>().map_err(|_| WgslError::InvalidInteger(s.into()))?;
                if i < len && matches!(bytes[i], b'u' | b'i' | b'f') { i += 1; }
                tokens.push(Token::Int(val));
            }
            continue;
        }
        if b == b'-' && i + 1 < len && bytes[i + 1] == b'>' {
            tokens.push(Token::Arrow);
            i += 2;
            continue;
        }
        let tok = match b {
            b'@' => Token::At, b'(' => Token::LParen, b')' => Token::RParen,
            b'{' => Token::LBrace, b'}' => Token::RBrace,
            b'<' => Token::LAngle, b'>' => Token::RAngle,
            b':' => Token::Colon, b';' => Token::Semicolon, b',' => Token::Comma,
            other if other.is_ascii() => Token::Other(other as char),
            other => return Err(WgslError::UnexpectedChar { ch: other as char, offset: i }),
        };
        tokens.push(tok);
        i += 1;
    }
    Ok(tokens)
}

#[derive(Debug, Clone)]
enum ParsedAttr {
    Group(u32), Binding(u32), Location(u32), Builtin(String),
    Align(u32), Size(u32), Vertex, Fragment, Compute, WorkgroupSize([u32; 3]), Other,
}

struct Parser { tokens: Vec<Token>, pos: usize }

impl Parser {
    fn new(tokens: Vec<Token>) -> Self { Self { tokens, pos: 0 } }
    fn peek(&self) -> Option<&Token> { self.tokens.get(self.pos) }
    fn next(&mut self) -> Option<Token> {
        let t = self.tokens.get(self.pos).cloned()?;
        self.pos += 1;
        Some(t)
    }

    fn expect(&mut self, expected: Token, label: &str) -> Result<(), WgslError> {
        match self.next() {
            Some(t) if t == expected => Ok(()),
            Some(found) => Err(WgslError::UnexpectedToken { expected: label.into(), found: format!("{:?}", found) }),
            None => Err(WgslError::UnexpectedEof),
        }
    }

    fn expect_ident(&mut self) -> Result<String, WgslError> {
        match self.next() {
            Some(Token::Ident(s)) => Ok(s),
            Some(found) => Err(WgslError::UnexpectedToken { expected: "identifier".into(), found: format!("{:?}", found) }),
            None => Err(WgslError::UnexpectedEof),
        }
    }

    fn expect_int(&mut self) -> Result<u32, WgslError> {
        match self.next() {
            Some(Token::Int(v)) => Ok(v),
            Some(found) => Err(WgslError::UnexpectedToken { expected: "integer".into(), found: format!("{:?}", found) }),
            None => Err(WgslError::UnexpectedEof),
        }
    }

    fn parse_paren_int(&mut self) -> Result<u32, WgslError> {
        self.expect(Token::LParen, "'('")?;
        let v = self.expect_int()?;
        self.expect(Token::RParen, "')'")?;
        Ok(v)
    }

    fn parse_angle_scalar(&mut self) -> Result<WgslScalar, WgslError> {
        self.expect(Token::LAngle, "'<'")?;
        let name = self.expect_ident()?;
        let s = match name.as_str() {
            "f32" => WgslScalar::F32, "f16" => WgslScalar::F16,
            "u32" => WgslScalar::U32, "i32" => WgslScalar::I32, "bool" => WgslScalar::Bool,
            _ => return Err(WgslError::UnknownType(name)),
        };
        self.expect(Token::RAngle, "'>'")?;
        Ok(s)
    }

    fn skip_balanced(&mut self, open: Token, close: Token) -> Result<(), WgslError> {
        self.expect(open.clone(), "opening delimiter")?;
        let mut depth = 1u32;
        while depth > 0 {
            match self.next() {
                Some(t) if t == open => depth += 1,
                Some(t) if t == close => depth -= 1,
                Some(_) => {}
                None => return Err(WgslError::UnexpectedEof),
            }
        }
        Ok(())
    }

    fn parse_attributes(&mut self) -> Result<Vec<ParsedAttr>, WgslError> {
        let mut attrs = Vec::new();
        while self.peek() == Some(&Token::At) {
            self.next();
            let name = self.expect_ident()?;
            let attr = match name.as_str() {
                "group" => ParsedAttr::Group(self.parse_paren_int()?),
                "binding" => ParsedAttr::Binding(self.parse_paren_int()?),
                "location" => ParsedAttr::Location(self.parse_paren_int()?),
                "align" => ParsedAttr::Align(self.parse_paren_int()?),
                "size" => ParsedAttr::Size(self.parse_paren_int()?),
                "builtin" => {
                    self.expect(Token::LParen, "'('")?;
                    let b = self.expect_ident()?;
                    self.expect(Token::RParen, "')'")?;
                    ParsedAttr::Builtin(b)
                }
                "vertex" => ParsedAttr::Vertex,
                "fragment" => ParsedAttr::Fragment,
                "compute" => ParsedAttr::Compute,
                "workgroup_size" => {
                    self.expect(Token::LParen, "'('")?;
                    let x = self.expect_int()?;
                    let (mut y, mut z) = (1u32, 1u32);
                    if self.peek() == Some(&Token::Comma) {
                        self.next();
                        if self.peek() != Some(&Token::RParen) {
                            y = self.expect_int()?;
                            if self.peek() == Some(&Token::Comma) {
                                self.next();
                                if self.peek() != Some(&Token::RParen) {
                                    z = self.expect_int()?;
                                    if self.peek() == Some(&Token::Comma) { self.next(); }
                                }
                            }
                        }
                    }
                    self.expect(Token::RParen, "')'")?;
                    ParsedAttr::WorkgroupSize([x, y, z])
                }
                _ => {
                    if self.peek() == Some(&Token::LParen) {
                        self.skip_balanced(Token::LParen, Token::RParen)?;
                    }
                    ParsedAttr::Other
                }
            };
            attrs.push(attr);
        }
        Ok(attrs)
    }

    fn parse_type(&mut self) -> Result<WgslType, WgslError> {
        let name = self.expect_ident()?;
        Ok(match name.as_str() {
            "f32" => WgslType::Scalar(WgslScalar::F32),
            "f16" => WgslType::Scalar(WgslScalar::F16),
            "u32" => WgslType::Scalar(WgslScalar::U32),
            "i32" => WgslType::Scalar(WgslScalar::I32),
            "bool" => WgslType::Scalar(WgslScalar::Bool),
            "vec2f" => WgslType::Vec2(WgslScalar::F32), "vec2h" => WgslType::Vec2(WgslScalar::F16),
            "vec2u" => WgslType::Vec2(WgslScalar::U32), "vec2i" => WgslType::Vec2(WgslScalar::I32),
            "vec3f" => WgslType::Vec3(WgslScalar::F32), "vec3h" => WgslType::Vec3(WgslScalar::F16),
            "vec3u" => WgslType::Vec3(WgslScalar::U32), "vec3i" => WgslType::Vec3(WgslScalar::I32),
            "vec4f" => WgslType::Vec4(WgslScalar::F32), "vec4h" => WgslType::Vec4(WgslScalar::F16),
            "vec4u" => WgslType::Vec4(WgslScalar::U32), "vec4i" => WgslType::Vec4(WgslScalar::I32),
            "mat2x2f" => WgslType::Mat2x2(WgslScalar::F32),
            "mat3x3f" => WgslType::Mat3x3(WgslScalar::F32),
            "mat4x4f" => WgslType::Mat4x4(WgslScalar::F32),
            "vec2" => WgslType::Vec2(self.parse_angle_scalar()?),
            "vec3" => WgslType::Vec3(self.parse_angle_scalar()?),
            "vec4" => WgslType::Vec4(self.parse_angle_scalar()?),
            "mat2x2" => WgslType::Mat2x2(self.parse_angle_scalar()?),
            "mat3x3" => WgslType::Mat3x3(self.parse_angle_scalar()?),
            "mat4x4" => WgslType::Mat4x4(self.parse_angle_scalar()?),
            "atomic" => WgslType::Atomic(self.parse_angle_scalar()?),
            "texture_2d" => WgslType::Texture2d(self.parse_angle_scalar()?),
            "texture_cube" => WgslType::TextureCube(self.parse_angle_scalar()?),
            "texture_depth_2d" => WgslType::TextureDepth2d,
            "sampler" => WgslType::Sampler,
            "sampler_comparison" => WgslType::SamplerComparison,
            "array" => {
                self.expect(Token::LAngle, "'<'")?;
                let elem = self.parse_type()?;
                let count = if self.peek() == Some(&Token::Comma) {
                    self.next();
                    Some(self.expect_int()?)
                } else { None };
                self.expect(Token::RAngle, "'>'")?;
                WgslType::Array { element: Box::new(elem), count }
            }
            other => WgslType::Struct(other.to_string()),
        })
    }

    fn parse_struct(&mut self, structs: &mut BTreeMap<String, WgslStructLayout>) -> Result<(), WgslError> {
        let name = self.expect_ident()?;
        if structs.contains_key(&name) { return Err(WgslError::DuplicateStruct(name)); }
        self.expect(Token::LBrace, "'{'")?;

        let (mut fields, mut offset_cur, mut st_align, mut has_rt) = (Vec::new(), 0u32, 1u32, false);
        while self.peek() != Some(&Token::RBrace) {
            let f_attrs = self.parse_attributes()?;
            let f_name = self.expect_ident()?;
            self.expect(Token::Colon, "':'")?;
            let f_ty = self.parse_type()?;
            if self.peek() == Some(&Token::Comma) { self.next(); }
            if has_rt {
                return Err(WgslError::RuntimeArrayNotLast { struct_name: name, field_name: f_name });
            }

            let (mut loc, mut bi, mut ex_a, mut ex_s) = (None, None, None, None);
            for a in f_attrs {
                match a {
                    ParsedAttr::Location(l) => loc = Some(l),
                    ParsedAttr::Builtin(b) => bi = Some(b),
                    ParsedAttr::Align(al) => ex_a = Some(al),
                    ParsedAttr::Size(sz) => ex_s = Some(sz),
                    _ => {}
                }
            }

            let lay = compute_wgsl_type_layout(&f_ty, structs)?;
            let align = ex_a.map_or(lay.align, |a| a.max(lay.align));
            let size = ex_s.map_or(lay.size, |s| s.max(lay.size));
            let offset = round_up(align, offset_cur).ok_or_else(|| WgslError::LayoutOverflow(name.clone()))?;
            offset_cur = offset.checked_add(size).ok_or_else(|| WgslError::LayoutOverflow(name.clone()))?;
            st_align = st_align.max(align);
            if lay.is_runtime_sized { has_rt = true; }

            fields.push(WgslStructField { name: f_name, ty: f_ty, offset, size, align, location: loc, builtin: bi });
        }
        self.expect(Token::RBrace, "'}'")?;
        if self.peek() == Some(&Token::Semicolon) { self.next(); }
        let total = round_up(st_align, offset_cur).ok_or_else(|| WgslError::LayoutOverflow(name.clone()))?;
        structs.insert(name.clone(), WgslStructLayout {
            name, fields, align: st_align, size: total, has_runtime_sized_array: has_rt,
        });
        Ok(())
    }

    fn parse_var_binding(
        &mut self,
        attrs: &[ParsedAttr],
        structs: &BTreeMap<String, WgslStructLayout>,
        bindings: &mut Vec<WgslBinding>,
    ) -> Result<(), WgslError> {
        let (mut group, mut binding) = (None, None);
        for a in attrs {
            match a {
                ParsedAttr::Group(g) => group = Some(*g),
                ParsedAttr::Binding(b) => binding = Some(*b),
                _ => {}
            }
        }
        let (mut space, mut access, mut is_priv) = (WgslAddressSpace::Handle, WgslAccessMode::Read, false);
        if self.peek() == Some(&Token::LAngle) {
            self.next();
            let sp = self.expect_ident()?;
            match sp.as_str() {
                "uniform" => { space = WgslAddressSpace::Uniform; access = WgslAccessMode::Read; }
                "storage" => {
                    space = WgslAddressSpace::Storage;
                    access = WgslAccessMode::Read;
                    if self.peek() == Some(&Token::Comma) {
                        self.next();
                        let mode = self.expect_ident()?;
                        access = match mode.as_str() {
                            "read" => WgslAccessMode::Read,
                            "read_write" => WgslAccessMode::ReadWrite,
                            other => return Err(WgslError::UnexpectedToken { expected: "read|read_write".into(), found: other.into() }),
                        };
                    }
                }
                "private" | "workgroup" => is_priv = true,
                other => return Err(WgslError::UnexpectedToken { expected: "address space".into(), found: other.into() }),
            }
            self.expect(Token::RAngle, "'>'")?;
        }
        let name = self.expect_ident()?;
        self.expect(Token::Colon, "':'")?;
        let ty = self.parse_type()?;
        while let Some(t) = self.next() { if t == Token::Semicolon { break; } }
        if is_priv { return Ok(()); }
        let _ = compute_wgsl_type_layout(&ty, structs)?;

        if let (Some(g), Some(b)) = (group, binding) {
            if bindings.iter().any(|x| x.group == g && x.binding == b) {
                return Err(WgslError::DuplicateBinding { group: g, binding: b });
            }
            bindings.push(WgslBinding { group: g, binding: b, name, address_space: space, access_mode: access, ty });
        }
        Ok(())
    }

    fn parse_fn(
        &mut self,
        attrs: &[ParsedAttr],
        structs: &BTreeMap<String, WgslStructLayout>,
        entry_points: &mut Vec<WgslEntryPoint>,
    ) -> Result<(), WgslError> {
        let name = self.expect_ident()?;
        let (mut stage, mut wg_size) = (None, None);
        for a in attrs {
            match a {
                ParsedAttr::Vertex => stage = Some(ShaderStage::Vertex),
                ParsedAttr::Fragment => stage = Some(ShaderStage::Fragment),
                ParsedAttr::Compute => stage = Some(ShaderStage::Compute),
                ParsedAttr::WorkgroupSize(wg) => wg_size = Some(*wg),
                _ => {}
            }
        }

        self.expect(Token::LParen, "'('")?;
        let mut input_locations = Vec::new();
        while self.peek() != Some(&Token::RParen) {
            let p_attrs = self.parse_attributes()?;
            let _ = self.expect_ident()?;
            self.expect(Token::Colon, "':'")?;
            let p_ty = self.parse_type()?;
            for pa in &p_attrs { if let ParsedAttr::Location(l) = pa { input_locations.push(*l); } }
            if let WgslType::Struct(ref sn) = p_ty {
                if let Some(st) = structs.get(sn) {
                    input_locations.extend(st.fields.iter().filter_map(|f| f.location));
                }
            }
            if self.peek() == Some(&Token::Comma) { self.next(); }
        }
        self.expect(Token::RParen, "')'")?;

        let mut output_locations = Vec::new();
        if self.peek() == Some(&Token::Arrow) {
            self.next();
            let r_attrs = self.parse_attributes()?;
            for ra in &r_attrs { if let ParsedAttr::Location(l) = ra { output_locations.push(*l); } }
            let r_ty = self.parse_type()?;
            if let WgslType::Struct(ref sn) = r_ty {
                if let Some(st) = structs.get(sn) {
                    output_locations.extend(st.fields.iter().filter_map(|f| f.location));
                }
            }
        }
        self.skip_balanced(Token::LBrace, Token::RBrace)?;

        if let Some(st) = stage {
            if entry_points.iter().any(|ep| ep.name == name) {
                return Err(WgslError::DuplicateEntryPoint(name));
            }
            match st {
                ShaderStage::Compute => {
                    let [x, y, z] = wg_size.ok_or_else(|| WgslError::MissingWorkgroupSize(name.clone()))?;
                    if x == 0 || y == 0 || z == 0 {
                        return Err(WgslError::InvalidWorkgroupDimension { entry_point: name, x, y, z });
                    }
                    let inv = (x as u64) * (y as u64) * (z as u64);
                    if x > MAX_COMPUTE_WORKGROUP_SIZE_X || y > MAX_COMPUTE_WORKGROUP_SIZE_Y
                        || z > MAX_COMPUTE_WORKGROUP_SIZE_Z
                        || inv > MAX_COMPUTE_INVOCATIONS_PER_WORKGROUP as u64
                    {
                        return Err(WgslError::WorkgroupLimitExceeded {
                            entry_point: name, x, y, z, invocations: inv,
                            max_invocations: MAX_COMPUTE_INVOCATIONS_PER_WORKGROUP,
                        });
                    }
                }
                ShaderStage::Vertex | ShaderStage::Fragment if wg_size.is_some() => {
                    return Err(WgslError::WorkgroupSizeOnNonCompute(name));
                }
                _ => {}
            }
            entry_points.push(WgslEntryPoint {
                name, stage: st, workgroup_size: wg_size, input_locations, output_locations,
            });
        }
        Ok(())
    }
}

/// Parse and validate a WGSL shader module.
pub fn parse_wgsl(source: &str) -> Result<WgslModule, WgslError> {
    let mut parser = Parser::new(lex_wgsl(source)?);
    let (mut structs, mut bindings, mut entry_points) = (BTreeMap::new(), Vec::new(), Vec::new());

    while parser.peek().is_some() {
        let attrs = parser.parse_attributes()?;
        let Some(tok) = parser.next() else { break; };
        match tok {
            Token::Ident(ref kw) if kw == "struct" => parser.parse_struct(&mut structs)?,
            Token::Ident(ref kw) if kw == "var" => parser.parse_var_binding(&attrs, &structs, &mut bindings)?,
            Token::Ident(ref kw) if kw == "fn" => parser.parse_fn(&attrs, &structs, &mut entry_points)?,
            Token::Ident(ref kw) if matches!(kw.as_str(), "const" | "override" | "alias") => {
                while let Some(t) = parser.next() { if t == Token::Semicolon { break; } }
            }
            Token::Semicolon => {}
            other => return Err(WgslError::UnexpectedToken { expected: "top-level item".into(), found: format!("{:?}", other) }),
        }
    }
    Ok(WgslModule { structs, bindings, entry_points })
}

// ============================================================================
// 5. WebGPU Resource Types, Formats, Pipeline States & Errors
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)] pub struct BufferId(pub u32);
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)] pub struct TextureId(pub u32);
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)] pub struct SamplerId(pub u32);
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)] pub struct ShaderModuleId(pub u32);
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)] pub struct BindGroupLayoutId(pub u32);
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)] pub struct BindGroupId(pub u32);
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)] pub struct RenderPipelineId(pub u32);
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)] pub struct ComputePipelineId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BufferUsage(u32);

impl BufferUsage {
    pub const VERTEX: Self = Self(1 << 0);
    pub const INDEX: Self = Self(1 << 1);
    pub const UNIFORM: Self = Self(1 << 2);
    pub const STORAGE: Self = Self(1 << 3);
    pub const INDIRECT: Self = Self(1 << 4);
    pub const COPY_SRC: Self = Self(1 << 5);
    pub const COPY_DST: Self = Self(1 << 6);
    pub const fn union(self, other: Self) -> Self { Self(self.0 | other.0) }
    pub const fn contains(self, other: Self) -> bool { (self.0 & other.0) == other.0 }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TextureFormat {
    Bgra8UnormSrgb,
    Rgba8Unorm,
    Rgba8UnormSrgb,
    Rgba16Float,
    Depth24PlusStencil8,
    Depth32Float,
}

impl TextureFormat {
    pub const fn is_depth_stencil(self) -> bool { matches!(self, Self::Depth24PlusStencil8 | Self::Depth32Float) }
    pub const fn is_color(self) -> bool { !self.is_depth_stencil() }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IndexFormat { Uint16, Uint32 }
impl IndexFormat {
    pub const fn byte_size(self) -> u64 { match self { Self::Uint16 => 2, Self::Uint32 => 4 } }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VertexStepMode { Vertex, Instance }

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VertexFormat { Float32, Float32x2, Float32x3, Float32x4, Uint32, Uint32x2, Uint32x4, Unorm8x4 }
impl VertexFormat {
    pub const fn byte_size(self) -> u64 {
        match self {
            Self::Float32 | Self::Uint32 | Self::Unorm8x4 => 4,
            Self::Float32x2 | Self::Uint32x2 => 8,
            Self::Float32x3 => 12,
            Self::Float32x4 | Self::Uint32x4 => 16,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VertexAttribute { pub format: VertexFormat, pub offset: u64, pub shader_location: u32 }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VertexBufferLayout {
    pub array_stride: u64,
    pub step_mode: VertexStepMode,
    pub attributes: Vec<VertexAttribute>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PrimitiveTopology { PointList, LineList, TriangleList, TriangleStrip }
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CullMode { None, Front, Back }
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FrontFace { Ccw, Cw }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PrimitiveState { pub topology: PrimitiveTopology, pub cull_mode: CullMode, pub front_face: FrontFace }
impl Default for PrimitiveState {
    fn default() -> Self {
        Self { topology: PrimitiveTopology::TriangleList, cull_mode: CullMode::Back, front_face: FrontFace::Ccw }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CompareFunction { Never, Less, Equal, LessEqual, Greater, NotEqual, GreaterEqual, Always }
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StencilOperation { Keep, Zero, Replace, Invert, IncrementClamp, DecrementClamp }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StencilFaceState {
    pub compare: CompareFunction, pub fail_op: StencilOperation,
    pub depth_fail_op: StencilOperation, pub pass_op: StencilOperation,
}
impl Default for StencilFaceState {
    fn default() -> Self {
        Self {
            compare: CompareFunction::Always, fail_op: StencilOperation::Keep,
            depth_fail_op: StencilOperation::Keep, pass_op: StencilOperation::Keep,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DepthStencilState {
    pub format: TextureFormat,
    pub depth_write_enabled: bool,
    pub depth_compare: CompareFunction,
    pub stencil_front: StencilFaceState,
    pub stencil_back: StencilFaceState,
    pub stencil_read_mask: u32,
    pub stencil_write_mask: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BlendFactor { Zero, One, SrcAlpha, OneMinusSrcAlpha, DstAlpha, OneMinusDstAlpha }
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BlendOperation { Add, Subtract, ReverseSubtract, Min, Max }
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlendComponent { pub src_factor: BlendFactor, pub dst_factor: BlendFactor, pub operation: BlendOperation }
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlendState { pub color: BlendComponent, pub alpha: BlendComponent }

impl BlendState {
    pub const ALPHA_BLENDING: Self = Self {
        color: BlendComponent { src_factor: BlendFactor::SrcAlpha, dst_factor: BlendFactor::OneMinusSrcAlpha, operation: BlendOperation::Add },
        alpha: BlendComponent { src_factor: BlendFactor::One, dst_factor: BlendFactor::OneMinusSrcAlpha, operation: BlendOperation::Add },
    };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ColorTargetState { pub format: TextureFormat, pub blend: Option<BlendState>, pub write_mask: u8 }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MultisampleState { pub count: u32, pub mask: u64, pub alpha_to_coverage_enabled: bool }
impl Default for MultisampleState {
    fn default() -> Self { Self { count: 1, mask: !0, alpha_to_coverage_enabled: false } }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GpuBindingResourceType {
    UniformBuffer,
    StorageBuffer { read_only: bool },
    Texture2d, TextureCube, TextureDepth2d, Sampler,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpuBindGroupLayoutEntry {
    pub binding: u32,
    pub visibility: ShaderStageFlags,
    pub resource_type: GpuBindingResourceType,
    pub min_binding_size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpuBindGroupLayout {
    pub id: BindGroupLayoutId,
    pub label: String,
    pub entries: Vec<GpuBindGroupLayoutEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GpuBindingResource {
    Buffer { buffer_id: BufferId, offset: u64, size: u64 },
    TextureView { texture_id: TextureId },
    Sampler { sampler_id: SamplerId },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpuBindGroupEntry { pub binding: u32, pub resource: GpuBindingResource }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpuBindGroup { pub id: BindGroupId, pub layout_id: BindGroupLayoutId, pub entries: Vec<GpuBindGroupEntry> }

#[derive(Debug, Clone)]
pub struct GpuBuffer { pub id: BufferId, pub label: String, pub size: u64, pub usage: BufferUsage, pub data: Vec<u8> }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpuTextureDescriptor {
    pub label: String, pub width: u32, pub height: u32, pub format: TextureFormat, pub sample_count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpuTexture {
    pub id: TextureId, pub label: String, pub width: u32, pub height: u32, pub format: TextureFormat, pub sample_count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpuSampler { pub id: SamplerId, pub label: String }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VertexState { pub module: ShaderModuleId, pub entry_point: String, pub buffers: Vec<VertexBufferLayout> }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FragmentState { pub module: ShaderModuleId, pub entry_point: String, pub targets: Vec<ColorTargetState> }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderPipelineDescriptor {
    pub label: String,
    pub bind_group_layouts: Vec<BindGroupLayoutId>,
    pub vertex: VertexState,
    pub primitive: PrimitiveState,
    pub depth_stencil: Option<DepthStencilState>,
    pub multisample: MultisampleState,
    pub fragment: Option<FragmentState>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpuRenderPipeline { pub id: RenderPipelineId, pub descriptor: RenderPipelineDescriptor }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComputePipelineDescriptor {
    pub label: String,
    pub bind_group_layouts: Vec<BindGroupLayoutId>,
    pub module: ShaderModuleId,
    pub entry_point: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpuComputePipeline {
    pub id: ComputePipelineId,
    pub descriptor: ComputePipelineDescriptor,
    pub workgroup_size: [u32; 3],
}

/// Zero-copy swapchain presentation descriptor for SexOS Display Surface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SexDisplaySurfacePresent {
    pub surface_id: u32,
    pub texture_id: TextureId,
    pub width: u32,
    pub height: u32,
    pub format: TextureFormat,
    pub frame_index: u64,
    pub vsync: bool,
    pub zero_copy_dma_buf_handle: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GpuError {
    Wgsl(WgslError),
    UnknownShaderModule(ShaderModuleId),
    UnknownBindGroupLayout(BindGroupLayoutId),
    UnknownBindGroup(BindGroupId),
    UnknownBuffer(BufferId),
    UnknownTexture(TextureId),
    UnknownSampler(SamplerId),
    UnknownRenderPipeline(RenderPipelineId),
    UnknownComputePipeline(ComputePipelineId),
    EntryPointNotFound { entry_point: String, stage: ShaderStage },
    InvalidSampleCount(u32),
    InvalidTextureFormat { context: String, format: TextureFormat },
    InvalidVertexLayout(String),
    BindGroupLayoutMismatch { group: u32, binding: u32, reason: String },
    BindGroupResourceMismatch { binding: u32, reason: String },
    BufferUsageMismatch { buffer_id: BufferId, expected: String },
    BufferOutOfBounds { buffer_id: BufferId, offset: u64, size: u64, buffer_size: u64 },
    UnalignedBufferOffset { buffer_id: BufferId, offset: u64, required_alignment: u64 },
    MissingPipeline,
    MissingBindGroup { group: u32 },
    MissingVertexBuffer { slot: u32 },
    MissingIndexBuffer,
    RenderPassAttachmentMismatch(String),
    DrawOutOfBounds(String),
    DispatchLimitExceeded { x: u32, y: u32, z: u32 },
    InvalidSurfacePresent(String),
}

impl From<WgslError> for GpuError { fn from(e: WgslError) -> Self { Self::Wgsl(e) } }
impl fmt::Display for GpuError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { write!(f, "{:?}", self) }
}

// ============================================================================
// 6. Command Encoder, Render Pass & Compute Pass
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq)] pub enum LoadOp { Load, Clear([f32; 4]) }
#[derive(Debug, Clone, Copy, PartialEq, Eq)] pub enum StoreOp { Store, Discard }

#[derive(Debug, Clone, PartialEq)]
pub struct RenderPassColorAttachment {
    pub texture_id: TextureId, pub resolve_target: Option<TextureId>, pub load_op: LoadOp, pub store_op: StoreOp,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RenderPassDepthStencilAttachment {
    pub texture_id: TextureId, pub depth_clear_value: f32, pub depth_store_op: StoreOp,
    pub stencil_clear_value: u32, pub stencil_store_op: StoreOp,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RenderPassDescriptor {
    pub label: String,
    pub color_attachments: Vec<RenderPassColorAttachment>,
    pub depth_stencil_attachment: Option<RenderPassDepthStencilAttachment>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComputePassDescriptor { pub label: String }

#[derive(Debug, Clone, PartialEq)]
pub enum RenderCommand {
    SetPipeline(RenderPipelineId),
    SetBindGroup { group_index: u32, bind_group_id: BindGroupId },
    SetVertexBuffer { slot: u32, buffer_id: BufferId, offset: u64, size: Option<u64> },
    SetIndexBuffer { buffer_id: BufferId, format: IndexFormat, offset: u64, size: Option<u64> },
    SetViewport { x: f32, y: f32, width: f32, height: f32, min_depth: f32, max_depth: f32 },
    SetScissorRect { x: u32, y: u32, width: u32, height: u32 },
    Draw { vertex_count: u32, instance_count: u32, first_vertex: u32, first_instance: u32 },
    DrawIndexed { index_count: u32, instance_count: u32, first_index: u32, base_vertex: i32, first_instance: u32 },
    DrawIndirect { indirect_buffer_id: BufferId, indirect_offset: u64 },
    DrawIndexedIndirect { indirect_buffer_id: BufferId, indirect_offset: u64 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ComputeCommand {
    SetPipeline(ComputePipelineId),
    SetBindGroup { group_index: u32, bind_group_id: BindGroupId },
    DispatchWorkgroups { x: u32, y: u32, z: u32 },
    DispatchWorkgroupsIndirect { indirect_buffer_id: BufferId, indirect_offset: u64 },
}

#[derive(Debug, Clone, PartialEq)]
pub enum EncodedPass {
    Render { descriptor: RenderPassDescriptor, commands: Vec<RenderCommand> },
    Compute { descriptor: ComputePassDescriptor, commands: Vec<ComputeCommand> },
    Present(SexDisplaySurfacePresent),
}

#[derive(Debug, Clone, PartialEq)]
pub struct GpuCommandBuffer { pub label: String, pub passes: Vec<EncodedPass> }

#[derive(Debug, Clone)]
pub struct GpuCommandEncoder { label: String, passes: Vec<EncodedPass> }

impl GpuCommandEncoder {
    pub fn new(label: impl Into<String>) -> Self { Self { label: label.into(), passes: Vec::new() } }

    pub fn begin_render_pass(&mut self, descriptor: RenderPassDescriptor) -> GpuRenderPassEncoder<'_> {
        GpuRenderPassEncoder { encoder: self, descriptor, commands: Vec::new() }
    }

    pub fn begin_compute_pass(&mut self, descriptor: ComputePassDescriptor) -> GpuComputePassEncoder<'_> {
        GpuComputePassEncoder { encoder: self, descriptor, commands: Vec::new() }
    }

    pub fn present_surface(&mut self, present: SexDisplaySurfacePresent) {
        self.passes.push(EncodedPass::Present(present));
    }

    pub fn finish(self) -> GpuCommandBuffer {
        GpuCommandBuffer { label: self.label, passes: self.passes }
    }
}

pub struct GpuRenderPassEncoder<'a> {
    encoder: &'a mut GpuCommandEncoder,
    descriptor: RenderPassDescriptor,
    commands: Vec<RenderCommand>,
}

impl<'a> GpuRenderPassEncoder<'a> {
    pub fn set_pipeline(&mut self, pipeline_id: RenderPipelineId) {
        self.commands.push(RenderCommand::SetPipeline(pipeline_id));
    }
    pub fn set_bind_group(&mut self, group_index: u32, bind_group_id: BindGroupId) {
        self.commands.push(RenderCommand::SetBindGroup { group_index, bind_group_id });
    }
    pub fn set_vertex_buffer(&mut self, slot: u32, buffer_id: BufferId, offset: u64, size: Option<u64>) {
        self.commands.push(RenderCommand::SetVertexBuffer { slot, buffer_id, offset, size });
    }
    pub fn set_index_buffer(&mut self, buffer_id: BufferId, format: IndexFormat, offset: u64, size: Option<u64>) {
        self.commands.push(RenderCommand::SetIndexBuffer { buffer_id, format, offset, size });
    }
    pub fn set_viewport(&mut self, x: f32, y: f32, width: f32, height: f32, min_depth: f32, max_depth: f32) {
        self.commands.push(RenderCommand::SetViewport { x, y, width, height, min_depth, max_depth });
    }
    pub fn set_scissor_rect(&mut self, x: u32, y: u32, width: u32, height: u32) {
        self.commands.push(RenderCommand::SetScissorRect { x, y, width, height });
    }
    pub fn draw(&mut self, vertex_count: u32, instance_count: u32, first_vertex: u32, first_instance: u32) {
        self.commands.push(RenderCommand::Draw { vertex_count, instance_count, first_vertex, first_instance });
    }
    pub fn draw_indexed(&mut self, index_count: u32, instance_count: u32, first_index: u32, base_vertex: i32, first_instance: u32) {
        self.commands.push(RenderCommand::DrawIndexed { index_count, instance_count, first_index, base_vertex, first_instance });
    }
    pub fn draw_indirect(&mut self, indirect_buffer_id: BufferId, indirect_offset: u64) {
        self.commands.push(RenderCommand::DrawIndirect { indirect_buffer_id, indirect_offset });
    }
    pub fn draw_indexed_indirect(&mut self, indirect_buffer_id: BufferId, indirect_offset: u64) {
        self.commands.push(RenderCommand::DrawIndexedIndirect { indirect_buffer_id, indirect_offset });
    }
    pub fn end(self) {
        self.encoder.passes.push(EncodedPass::Render { descriptor: self.descriptor, commands: self.commands });
    }
}

pub struct GpuComputePassEncoder<'a> {
    encoder: &'a mut GpuCommandEncoder,
    descriptor: ComputePassDescriptor,
    commands: Vec<ComputeCommand>,
}

impl<'a> GpuComputePassEncoder<'a> {
    pub fn set_pipeline(&mut self, pipeline_id: ComputePipelineId) {
        self.commands.push(ComputeCommand::SetPipeline(pipeline_id));
    }
    pub fn set_bind_group(&mut self, group_index: u32, bind_group_id: BindGroupId) {
        self.commands.push(ComputeCommand::SetBindGroup { group_index, bind_group_id });
    }
    pub fn dispatch_workgroups(&mut self, x: u32, y: u32, z: u32) {
        self.commands.push(ComputeCommand::DispatchWorkgroups { x, y, z });
    }
    pub fn dispatch_workgroups_indirect(&mut self, indirect_buffer_id: BufferId, indirect_offset: u64) {
        self.commands.push(ComputeCommand::DispatchWorkgroupsIndirect { indirect_buffer_id, indirect_offset });
    }
    pub fn end(self) {
        self.encoder.passes.push(EncodedPass::Compute { descriptor: self.descriptor, commands: self.commands });
    }
}

// ============================================================================
// 7. Execution Telemetry & WebGPU Device
// ============================================================================

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExecutionTelemetry {
    pub render_passes_executed: u64,
    pub compute_passes_executed: u64,
    pub draw_calls: u64,
    pub indexed_draw_calls: u64,
    pub indirect_draw_calls: u64,
    pub vertices_processed: u64,
    pub primitives_assembled: u64,
    pub estimated_fragments: u64,
    pub compute_dispatches: u64,
    pub workgroups_dispatched: u64,
    pub compute_invocations: u64,
    pub surfaces_presented: Vec<SexDisplaySurfacePresent>,
}

#[derive(Debug, Default)]
pub struct GpuDevice {
    next_id: u32,
    shaders: BTreeMap<ShaderModuleId, WgslModule>,
    buffers: BTreeMap<BufferId, GpuBuffer>,
    textures: BTreeMap<TextureId, GpuTexture>,
    samplers: BTreeMap<SamplerId, GpuSampler>,
    bind_group_layouts: BTreeMap<BindGroupLayoutId, GpuBindGroupLayout>,
    bind_groups: BTreeMap<BindGroupId, GpuBindGroup>,
    render_pipelines: BTreeMap<RenderPipelineId, GpuRenderPipeline>,
    compute_pipelines: BTreeMap<ComputePipelineId, GpuComputePipeline>,
}

impl GpuDevice {
    pub fn new() -> Self { Self::default() }
    fn alloc_id(&mut self) -> u32 { self.next_id += 1; self.next_id }

    pub fn create_shader_module(&mut self, wgsl_source: &str) -> Result<ShaderModuleId, GpuError> {
        let module = parse_wgsl(wgsl_source)?;
        let id = ShaderModuleId(self.alloc_id());
        self.shaders.insert(id, module);
        Ok(id)
    }

    pub fn shader_module(&self, id: ShaderModuleId) -> Option<&WgslModule> { self.shaders.get(&id) }

    pub fn create_buffer(&mut self, label: impl Into<String>, size: u64, usage: BufferUsage) -> BufferId {
        let id = BufferId(self.alloc_id());
        self.buffers.insert(id, GpuBuffer { id, label: label.into(), size, usage, data: vec![0u8; size as usize] });
        id
    }

    pub fn create_buffer_with_data(&mut self, label: impl Into<String>, data: &[u8], usage: BufferUsage) -> BufferId {
        let id = BufferId(self.alloc_id());
        self.buffers.insert(id, GpuBuffer { id, label: label.into(), size: data.len() as u64, usage, data: data.to_vec() });
        id
    }

    fn check_buffer_range(
        &self,
        buffer_id: BufferId,
        required_usage: BufferUsage,
        usage_label: &str,
        offset: u64,
        size: u64,
        align: u64,
    ) -> Result<&GpuBuffer, GpuError> {
        let buf = self.buffers.get(&buffer_id).ok_or(GpuError::UnknownBuffer(buffer_id))?;
        if !buf.usage.contains(required_usage) {
            return Err(GpuError::BufferUsageMismatch { buffer_id, expected: usage_label.into() });
        }
        if align > 1 && offset % align != 0 {
            return Err(GpuError::UnalignedBufferOffset { buffer_id, offset, required_alignment: align });
        }
        let end = offset.checked_add(size).ok_or(GpuError::BufferOutOfBounds {
            buffer_id, offset, size, buffer_size: buf.size,
        })?;
        if end > buf.size {
            return Err(GpuError::BufferOutOfBounds { buffer_id, offset, size, buffer_size: buf.size });
        }
        Ok(buf)
    }

    pub fn write_buffer(&mut self, buffer_id: BufferId, offset: u64, data: &[u8]) -> Result<(), GpuError> {
        let len = data.len() as u64;
        self.check_buffer_range(buffer_id, BufferUsage::COPY_DST, "COPY_DST", offset, len, 1)?;
        let buf = self.buffers.get_mut(&buffer_id).ok_or(GpuError::UnknownBuffer(buffer_id))?;
        buf.data[offset as usize..(offset + len) as usize].copy_from_slice(data);
        Ok(())
    }

    pub fn create_texture(&mut self, desc: GpuTextureDescriptor) -> Result<TextureId, GpuError> {
        if desc.sample_count != 1 && desc.sample_count != 4 {
            return Err(GpuError::InvalidSampleCount(desc.sample_count));
        }
        if desc.width == 0 || desc.height == 0 {
            return Err(GpuError::RenderPassAttachmentMismatch("texture dimensions must be non-zero".into()));
        }
        let id = TextureId(self.alloc_id());
        self.textures.insert(id, GpuTexture {
            id, label: desc.label, width: desc.width, height: desc.height,
            format: desc.format, sample_count: desc.sample_count,
        });
        Ok(id)
    }

    pub fn create_sampler(&mut self, label: impl Into<String>) -> SamplerId {
        let id = SamplerId(self.alloc_id());
        self.samplers.insert(id, GpuSampler { id, label: label.into() });
        id
    }

    pub fn create_bind_group_layout(
        &mut self,
        label: impl Into<String>,
        entries: Vec<GpuBindGroupLayoutEntry>,
    ) -> Result<BindGroupLayoutId, GpuError> {
        for (i, e) in entries.iter().enumerate() {
            if entries[..i].iter().any(|p| p.binding == e.binding) {
                return Err(GpuError::BindGroupLayoutMismatch {
                    group: 0, binding: e.binding, reason: "duplicate binding index in layout".into(),
                });
            }
        }
        let id = BindGroupLayoutId(self.alloc_id());
        self.bind_group_layouts.insert(id, GpuBindGroupLayout { id, label: label.into(), entries });
        Ok(id)
    }

    pub fn create_bind_group(
        &mut self,
        layout_id: BindGroupLayoutId,
        entries: Vec<GpuBindGroupEntry>,
    ) -> Result<BindGroupId, GpuError> {
        let layout = self.bind_group_layouts.get(&layout_id).ok_or(GpuError::UnknownBindGroupLayout(layout_id))?;
        if entries.len() != layout.entries.len() {
            return Err(GpuError::BindGroupResourceMismatch {
                binding: 0, reason: format!("expected {} bindings, got {}", layout.entries.len(), entries.len()),
            });
        }
        for le in &layout.entries {
            let entry = entries.iter().find(|e| e.binding == le.binding).ok_or_else(|| {
                GpuError::BindGroupResourceMismatch { binding: le.binding, reason: "missing binding".into() }
            })?;
            match (&le.resource_type, &entry.resource) {
                (GpuBindingResourceType::UniformBuffer, GpuBindingResource::Buffer { buffer_id, offset, size }) => {
                    let buf = self.check_buffer_range(*buffer_id, BufferUsage::UNIFORM, "UNIFORM", *offset, *size, MIN_UNIFORM_BUFFER_OFFSET_ALIGNMENT)?;
                    if *size < le.min_binding_size {
                        return Err(GpuError::BufferOutOfBounds { buffer_id: *buffer_id, offset: *offset, size: *size, buffer_size: buf.size });
                    }
                }
                (GpuBindingResourceType::StorageBuffer { .. }, GpuBindingResource::Buffer { buffer_id, offset, size }) => {
                    let buf = self.check_buffer_range(*buffer_id, BufferUsage::STORAGE, "STORAGE", *offset, *size, MIN_STORAGE_BUFFER_OFFSET_ALIGNMENT)?;
                    if *size < le.min_binding_size {
                        return Err(GpuError::BufferOutOfBounds { buffer_id: *buffer_id, offset: *offset, size: *size, buffer_size: buf.size });
                    }
                }
                (GpuBindingResourceType::Texture2d | GpuBindingResourceType::TextureCube | GpuBindingResourceType::TextureDepth2d, GpuBindingResource::TextureView { texture_id }) => {
                    let tex = self.textures.get(texture_id).ok_or(GpuError::UnknownTexture(*texture_id))?;
                    if matches!(le.resource_type, GpuBindingResourceType::TextureDepth2d) && !tex.format.is_depth_stencil() {
                        return Err(GpuError::BindGroupResourceMismatch { binding: le.binding, reason: "expected depth texture".into() });
                    }
                }
                (GpuBindingResourceType::Sampler, GpuBindingResource::Sampler { sampler_id }) => {
                    if !self.samplers.contains_key(sampler_id) { return Err(GpuError::UnknownSampler(*sampler_id)); }
                }
                _ => return Err(GpuError::BindGroupResourceMismatch { binding: le.binding, reason: "resource kind mismatch".into() }),
            }
        }
        let id = BindGroupId(self.alloc_id());
        self.bind_groups.insert(id, GpuBindGroup { id, layout_id, entries });
        Ok(id)
    }

    fn expected_resource_type(b: &WgslBinding) -> GpuBindingResourceType {
        match b.address_space {
            WgslAddressSpace::Uniform => GpuBindingResourceType::UniformBuffer,
            WgslAddressSpace::Storage => GpuBindingResourceType::StorageBuffer { read_only: b.access_mode == WgslAccessMode::Read },
            WgslAddressSpace::Handle => match b.ty {
                WgslType::Texture2d(_) => GpuBindingResourceType::Texture2d,
                WgslType::TextureCube(_) => GpuBindingResourceType::TextureCube,
                WgslType::TextureDepth2d => GpuBindingResourceType::TextureDepth2d,
                WgslType::Sampler | WgslType::SamplerComparison => GpuBindingResourceType::Sampler,
                _ => GpuBindingResourceType::UniformBuffer,
            },
        }
    }

    fn validate_shader_bindings(
        &self,
        module: &WgslModule,
        required_stage: ShaderStageFlags,
        layout_ids: &[BindGroupLayoutId],
    ) -> Result<(), GpuError> {
        if layout_ids.len() > MAX_BIND_GROUPS {
            return Err(GpuError::BindGroupLayoutMismatch {
                group: layout_ids.len() as u32, binding: 0, reason: format!("exceeds max {} bind groups", MAX_BIND_GROUPS),
            });
        }
        for b in &module.bindings {
            let lid = *layout_ids.get(b.group as usize).ok_or_else(|| GpuError::BindGroupLayoutMismatch {
                group: b.group, binding: b.binding, reason: format!("missing layout for @group({})", b.group),
            })?;
            let layout = self.bind_group_layouts.get(&lid).ok_or(GpuError::UnknownBindGroupLayout(lid))?;
            let entry = layout.entries.iter().find(|e| e.binding == b.binding).ok_or_else(|| {
                GpuError::BindGroupLayoutMismatch { group: b.group, binding: b.binding, reason: format!("binding '{}' missing in layout", b.name) }
            })?;
            let expected = Self::expected_resource_type(b);
            if entry.resource_type != expected {
                return Err(GpuError::BindGroupLayoutMismatch {
                    group: b.group, binding: b.binding,
                    reason: format!("'{}' expects {:?}, layout has {:?}", b.name, expected, entry.resource_type),
                });
            }
            if !entry.visibility.contains(required_stage) {
                return Err(GpuError::BindGroupLayoutMismatch {
                    group: b.group, binding: b.binding, reason: format!("'{}' stage visibility mismatch", b.name),
                });
            }
        }
        Ok(())
    }

    pub fn create_render_pipeline(&mut self, desc: RenderPipelineDescriptor) -> Result<RenderPipelineId, GpuError> {
        if desc.multisample.count != 1 && desc.multisample.count != 4 {
            return Err(GpuError::InvalidSampleCount(desc.multisample.count));
        }
        let vs_mod = self.shaders.get(&desc.vertex.module).ok_or(GpuError::UnknownShaderModule(desc.vertex.module))?;
        if vs_mod.find_entry_point(&desc.vertex.entry_point, ShaderStage::Vertex).is_none() {
            return Err(GpuError::EntryPointNotFound { entry_point: desc.vertex.entry_point, stage: ShaderStage::Vertex });
        }
        if desc.vertex.buffers.len() > MAX_VERTEX_BUFFERS {
            return Err(GpuError::InvalidVertexLayout("too many vertex buffer slots".into()));
        }
        for (slot, vbl) in desc.vertex.buffers.iter().enumerate() {
            if vbl.array_stride == 0 && !vbl.attributes.is_empty() {
                return Err(GpuError::InvalidVertexLayout(format!("slot {} has zero stride", slot)));
            }
            for attr in &vbl.attributes {
                if vbl.array_stride > 0 && attr.offset + attr.format.byte_size() > vbl.array_stride {
                    return Err(GpuError::InvalidVertexLayout(format!("attribute @location({}) exceeds stride", attr.shader_location)));
                }
            }
        }
        if let Some(ds) = &desc.depth_stencil {
            if !ds.format.is_depth_stencil() {
                return Err(GpuError::InvalidTextureFormat { context: "depth_stencil".into(), format: ds.format });
            }
        }
        if let Some(frag) = &desc.fragment {
            let fs_mod = self.shaders.get(&frag.module).ok_or(GpuError::UnknownShaderModule(frag.module))?;
            if fs_mod.find_entry_point(&frag.entry_point, ShaderStage::Fragment).is_none() {
                return Err(GpuError::EntryPointNotFound { entry_point: frag.entry_point.clone(), stage: ShaderStage::Fragment });
            }
            for t in &frag.targets {
                if !t.format.is_color() {
                    return Err(GpuError::InvalidTextureFormat { context: "color_target".into(), format: t.format });
                }
            }
            if frag.module == desc.vertex.module {
                self.validate_shader_bindings(vs_mod, ShaderStageFlags::VERTEX_FRAGMENT, &desc.bind_group_layouts)?;
            } else {
                self.validate_shader_bindings(vs_mod, ShaderStageFlags::VERTEX, &desc.bind_group_layouts)?;
                self.validate_shader_bindings(fs_mod, ShaderStageFlags::FRAGMENT, &desc.bind_group_layouts)?;
            }
        } else {
            self.validate_shader_bindings(vs_mod, ShaderStageFlags::VERTEX, &desc.bind_group_layouts)?;
        }
        let id = RenderPipelineId(self.alloc_id());
        self.render_pipelines.insert(id, GpuRenderPipeline { id, descriptor: desc });
        Ok(id)
    }

    pub fn create_compute_pipeline(&mut self, desc: ComputePipelineDescriptor) -> Result<ComputePipelineId, GpuError> {
        let cs_mod = self.shaders.get(&desc.module).ok_or(GpuError::UnknownShaderModule(desc.module))?;
        let ep = cs_mod.find_entry_point(&desc.entry_point, ShaderStage::Compute).ok_or_else(|| {
            GpuError::EntryPointNotFound { entry_point: desc.entry_point.clone(), stage: ShaderStage::Compute }
        })?;
        let workgroup_size = ep.workgroup_size.unwrap_or([1, 1, 1]);
        self.validate_shader_bindings(cs_mod, ShaderStageFlags::COMPUTE, &desc.bind_group_layouts)?;
        let id = ComputePipelineId(self.alloc_id());
        self.compute_pipelines.insert(id, GpuComputePipeline { id, descriptor: desc, workgroup_size });
        Ok(id)
    }

    /// Execute a deterministic reference validation pass over all encoded commands.
    pub fn submit_and_execute(&self, cmd_buf: &GpuCommandBuffer) -> Result<ExecutionTelemetry, GpuError> {
        let mut telemetry = ExecutionTelemetry::default();
        for pass in &cmd_buf.passes {
            match pass {
                EncodedPass::Render { descriptor, commands } => self.execute_render_pass(descriptor, commands, &mut telemetry)?,
                EncodedPass::Compute { descriptor: _, commands } => self.execute_compute_pass(commands, &mut telemetry)?,
                EncodedPass::Present(p) => {
                    self.validate_surface_present(p)?;
                    telemetry.surfaces_presented.push(p.clone());
                }
            }
        }
        Ok(telemetry)
    }

    fn execute_render_pass(
        &self,
        desc: &RenderPassDescriptor,
        commands: &[RenderCommand],
        telemetry: &mut ExecutionTelemetry,
    ) -> Result<(), GpuError> {
        let mut dims: Option<(u32, u32, u32)> = None;
        for att in &desc.color_attachments {
            let tex = self.textures.get(&att.texture_id).ok_or(GpuError::UnknownTexture(att.texture_id))?;
            if !tex.format.is_color() {
                return Err(GpuError::RenderPassAttachmentMismatch("non-color format on color attachment".into()));
            }
            match dims {
                None => dims = Some((tex.width, tex.height, tex.sample_count)),
                Some(d) if d != (tex.width, tex.height, tex.sample_count) => {
                    return Err(GpuError::RenderPassAttachmentMismatch("color attachment size/sample mismatch".into()));
                }
                _ => {}
            }
            if let Some(rid) = att.resolve_target {
                let res = self.textures.get(&rid).ok_or(GpuError::UnknownTexture(rid))?;
                if tex.sample_count <= 1 || res.sample_count != 1
                    || res.width != tex.width || res.height != tex.height || res.format != tex.format
                {
                    return Err(GpuError::RenderPassAttachmentMismatch("invalid MSAA resolve target".into()));
                }
            }
        }
        if let Some(ds) = &desc.depth_stencil_attachment {
            let tex = self.textures.get(&ds.texture_id).ok_or(GpuError::UnknownTexture(ds.texture_id))?;
            if !tex.format.is_depth_stencil() {
                return Err(GpuError::RenderPassAttachmentMismatch("non-depth format on depth attachment".into()));
            }
            if let Some(d) = dims {
                if d != (tex.width, tex.height, tex.sample_count) {
                    return Err(GpuError::RenderPassAttachmentMismatch("depth attachment size/sample mismatch".into()));
                }
            }
        }

        let mut pipe_opt: Option<&GpuRenderPipeline> = None;
        let mut groups: BTreeMap<u32, BindGroupId> = BTreeMap::new();
        let mut vbs: BTreeMap<u32, (BufferId, u64, u64)> = BTreeMap::new();
        let mut ib: Option<(BufferId, IndexFormat, u64, u64)> = None;

        for cmd in commands {
            match cmd {
                RenderCommand::SetPipeline(pid) => {
                    let pipe = self.render_pipelines.get(pid).ok_or(GpuError::UnknownRenderPipeline(*pid))?;
                    if let Some((_, _, s)) = dims {
                        if pipe.descriptor.multisample.count != s {
                            return Err(GpuError::RenderPassAttachmentMismatch("pipeline MSAA mismatch".into()));
                        }
                    }
                    if let Some(frag) = &pipe.descriptor.fragment {
                        if frag.targets.len() != desc.color_attachments.len() {
                            return Err(GpuError::RenderPassAttachmentMismatch("color target count mismatch".into()));
                        }
                        for (t, a) in frag.targets.iter().zip(&desc.color_attachments) {
                            if t.format != self.textures[&a.texture_id].format {
                                return Err(GpuError::RenderPassAttachmentMismatch("color format mismatch".into()));
                            }
                        }
                    }
                    if let Some(pds) = &pipe.descriptor.depth_stencil {
                        let ads = desc.depth_stencil_attachment.as_ref().ok_or_else(|| {
                            GpuError::RenderPassAttachmentMismatch("pipeline requires depth attachment".into())
                        })?;
                        if pds.format != self.textures[&ads.texture_id].format {
                            return Err(GpuError::RenderPassAttachmentMismatch("depth format mismatch".into()));
                        }
                    }
                    pipe_opt = Some(pipe);
                }
                RenderCommand::SetBindGroup { group_index, bind_group_id } => {
                    if !self.bind_groups.contains_key(bind_group_id) { return Err(GpuError::UnknownBindGroup(*bind_group_id)); }
                    groups.insert(*group_index, *bind_group_id);
                }
                RenderCommand::SetVertexBuffer { slot, buffer_id, offset, size } => {
                    let buf = self.buffers.get(buffer_id).ok_or(GpuError::UnknownBuffer(*buffer_id))?;
                    let slice = size.unwrap_or_else(|| buf.size.saturating_sub(*offset));
                    self.check_buffer_range(*buffer_id, BufferUsage::VERTEX, "VERTEX", *offset, slice, 1)?;
                    vbs.insert(*slot, (*buffer_id, *offset, slice));
                }
                RenderCommand::SetIndexBuffer { buffer_id, format, offset, size } => {
                    let buf = self.buffers.get(buffer_id).ok_or(GpuError::UnknownBuffer(*buffer_id))?;
                    let slice = size.unwrap_or_else(|| buf.size.saturating_sub(*offset));
                    self.check_buffer_range(*buffer_id, BufferUsage::INDEX, "INDEX", *offset, slice, format.byte_size())?;
                    ib = Some((*buffer_id, *format, *offset, slice));
                }
                RenderCommand::SetViewport { .. } | RenderCommand::SetScissorRect { .. } => {}
                RenderCommand::Draw { vertex_count, instance_count, first_vertex, first_instance } => {
                    let pipe = pipe_opt.ok_or(GpuError::MissingPipeline)?;
                    self.validate_bound_groups(&pipe.descriptor.bind_group_layouts, &groups)?;
                    self.validate_draw_bounds(pipe, &vbs, *first_vertex as u64 + *vertex_count as u64, *first_instance as u64 + *instance_count as u64)?;
                    Self::record_draw(pipe, *vertex_count, *instance_count, false, false, telemetry);
                }
                RenderCommand::DrawIndexed { index_count, instance_count, first_index, base_vertex, first_instance } => {
                    let pipe = pipe_opt.ok_or(GpuError::MissingPipeline)?;
                    self.validate_bound_groups(&pipe.descriptor.bind_group_layouts, &groups)?;
                    let max_v = self.validate_index_range(ib, *first_index, *index_count, *base_vertex)?;
                    self.validate_draw_bounds(pipe, &vbs, max_v, *first_instance as u64 + *instance_count as u64)?;
                    Self::record_draw(pipe, *index_count, *instance_count, true, false, telemetry);
                }
                RenderCommand::DrawIndirect { indirect_buffer_id, indirect_offset } => {
                    let pipe = pipe_opt.ok_or(GpuError::MissingPipeline)?;
                    self.validate_bound_groups(&pipe.descriptor.bind_group_layouts, &groups)?;
                    let w = self.read_indirect_u32s(*indirect_buffer_id, *indirect_offset, 4)?;
                    self.validate_draw_bounds(pipe, &vbs, w[2] as u64 + w[0] as u64, w[3] as u64 + w[1] as u64)?;
                    Self::record_draw(pipe, w[0], w[1], false, true, telemetry);
                }
                RenderCommand::DrawIndexedIndirect { indirect_buffer_id, indirect_offset } => {
                    let pipe = pipe_opt.ok_or(GpuError::MissingPipeline)?;
                    self.validate_bound_groups(&pipe.descriptor.bind_group_layouts, &groups)?;
                    let w = self.read_indirect_u32s(*indirect_buffer_id, *indirect_offset, 5)?;
                    let max_v = self.validate_index_range(ib, w[2], w[0], w[3] as i32)?;
                    self.validate_draw_bounds(pipe, &vbs, max_v, w[4] as u64 + w[1] as u64)?;
                    Self::record_draw(pipe, w[0], w[1], true, true, telemetry);
                }
            }
        }
        telemetry.render_passes_executed += 1;
        Ok(())
    }

    fn execute_compute_pass(&self, commands: &[ComputeCommand], telemetry: &mut ExecutionTelemetry) -> Result<(), GpuError> {
        let mut pipe_opt: Option<&GpuComputePipeline> = None;
        let mut groups: BTreeMap<u32, BindGroupId> = BTreeMap::new();

        for cmd in commands {
            match cmd {
                ComputeCommand::SetPipeline(pid) => {
                    pipe_opt = Some(self.compute_pipelines.get(pid).ok_or(GpuError::UnknownComputePipeline(*pid))?);
                }
                ComputeCommand::SetBindGroup { group_index, bind_group_id } => {
                    if !self.bind_groups.contains_key(bind_group_id) { return Err(GpuError::UnknownBindGroup(*bind_group_id)); }
                    groups.insert(*group_index, *bind_group_id);
                }
                ComputeCommand::DispatchWorkgroups { x, y, z } => {
                    let pipe = pipe_opt.ok_or(GpuError::MissingPipeline)?;
                    self.validate_bound_groups(&pipe.descriptor.bind_group_layouts, &groups)?;
                    Self::record_dispatch(pipe, *x, *y, *z, telemetry)?;
                }
                ComputeCommand::DispatchWorkgroupsIndirect { indirect_buffer_id, indirect_offset } => {
                    let pipe = pipe_opt.ok_or(GpuError::MissingPipeline)?;
                    self.validate_bound_groups(&pipe.descriptor.bind_group_layouts, &groups)?;
                    let w = self.read_indirect_u32s(*indirect_buffer_id, *indirect_offset, 3)?;
                    Self::record_dispatch(pipe, w[0], w[1], w[2], telemetry)?;
                }
            }
        }
        telemetry.compute_passes_executed += 1;
        Ok(())
    }

    fn validate_bound_groups(&self, required: &[BindGroupLayoutId], bound: &BTreeMap<u32, BindGroupId>) -> Result<(), GpuError> {
        for (i, expected_layout) in required.iter().enumerate() {
            let g = i as u32;
            let bg_id = bound.get(&g).ok_or(GpuError::MissingBindGroup { group: g })?;
            let bg = self.bind_groups.get(bg_id).ok_or(GpuError::UnknownBindGroup(*bg_id))?;
            if bg.layout_id != *expected_layout {
                return Err(GpuError::BindGroupLayoutMismatch { group: g, binding: 0, reason: "bind group layout mismatch".into() });
            }
        }
        Ok(())
    }

    fn validate_draw_bounds(
        &self,
        pipe: &GpuRenderPipeline,
        vbs: &BTreeMap<u32, (BufferId, u64, u64)>,
        vertex_end: u64,
        instance_end: u64,
    ) -> Result<(), GpuError> {
        for (slot_i, layout) in pipe.descriptor.vertex.buffers.iter().enumerate() {
            let slot = slot_i as u32;
            let &(_, _, slice_len) = vbs.get(&slot).ok_or(GpuError::MissingVertexBuffer { slot })?;
            let count = match layout.step_mode {
                VertexStepMode::Vertex => vertex_end,
                VertexStepMode::Instance => instance_end,
            };
            let req = count.saturating_mul(layout.array_stride);
            if req > slice_len {
                return Err(GpuError::DrawOutOfBounds(format!("slot {} needs {} bytes, bound {}", slot, req, slice_len)));
            }
        }
        Ok(())
    }

    fn validate_index_range(
        &self,
        ib: Option<(BufferId, IndexFormat, u64, u64)>,
        first_index: u32,
        index_count: u32,
        base_vertex: i32,
    ) -> Result<u64, GpuError> {
        let (buf_id, format, base_off, slice_len) = ib.ok_or(GpuError::MissingIndexBuffer)?;
        let eb = format.byte_size();
        let start = (first_index as u64) * eb;
        let needed = (index_count as u64) * eb;
        if start + needed > slice_len {
            return Err(GpuError::DrawOutOfBounds("index range exceeds bound index buffer".into()));
        }
        if index_count == 0 { return Ok(0); }
        let buf = self.buffers.get(&buf_id).ok_or(GpuError::UnknownBuffer(buf_id))?;
        let mut max_end = 0u64;
        let abs = (base_off + start) as usize;
        for i in 0..(index_count as usize) {
            let p = abs + i * (eb as usize);
            let idx = match format {
                IndexFormat::Uint16 => u16::from_le_bytes([buf.data[p], buf.data[p + 1]]) as i64,
                IndexFormat::Uint32 => u32::from_le_bytes([buf.data[p], buf.data[p + 1], buf.data[p + 2], buf.data[p + 3]]) as i64,
            };
            let resolved = idx + (base_vertex as i64);
            if resolved < 0 { return Err(GpuError::DrawOutOfBounds("negative resolved vertex index".into())); }
            max_end = max_end.max((resolved as u64) + 1);
        }
        Ok(max_end)
    }

    fn read_indirect_u32s(&self, buffer_id: BufferId, offset: u64, words: usize) -> Result<Vec<u32>, GpuError> {
        let buf = self.check_buffer_range(buffer_id, BufferUsage::INDIRECT, "INDIRECT", offset, (words as u64) * 4, 4)?;
        let mut out = Vec::with_capacity(words);
        for i in 0..words {
            let p = (offset as usize) + i * 4;
            out.push(u32::from_le_bytes([buf.data[p], buf.data[p + 1], buf.data[p + 2], buf.data[p + 3]]));
        }
        Ok(out)
    }

    fn record_draw(
        pipe: &GpuRenderPipeline,
        count: u32,
        instances: u32,
        indexed: bool,
        indirect: bool,
        tel: &mut ExecutionTelemetry,
    ) {
        tel.draw_calls += 1;
        if indexed { tel.indexed_draw_calls += 1; }
        if indirect { tel.indirect_draw_calls += 1; }
        tel.vertices_processed += (count as u64) * (instances as u64);
        let prims_per_inst = match pipe.descriptor.primitive.topology {
            PrimitiveTopology::PointList => count as u64,
            PrimitiveTopology::LineList => (count / 2) as u64,
            PrimitiveTopology::TriangleList => (count / 3) as u64,
            PrimitiveTopology::TriangleStrip => if count >= 3 { (count - 2) as u64 } else { 0 },
        };
        let prims = prims_per_inst * (instances as u64);
        tel.primitives_assembled += prims;
        if pipe.descriptor.fragment.is_some() {
            tel.estimated_fragments += prims * 16 * (pipe.descriptor.multisample.count as u64);
        }
    }

    fn record_dispatch(pipe: &GpuComputePipeline, x: u32, y: u32, z: u32, tel: &mut ExecutionTelemetry) -> Result<(), GpuError> {
        if x > MAX_COMPUTE_WORKGROUPS_PER_DIMENSION || y > MAX_COMPUTE_WORKGROUPS_PER_DIMENSION || z > MAX_COMPUTE_WORKGROUPS_PER_DIMENSION {
            return Err(GpuError::DispatchLimitExceeded { x, y, z });
        }
        let groups = (x as u64) * (y as u64) * (z as u64);
        let [wx, wy, wz] = pipe.workgroup_size;
        tel.compute_dispatches += 1;
        tel.workgroups_dispatched += groups;
        tel.compute_invocations += groups * (wx as u64) * (wy as u64) * (wz as u64);
        Ok(())
    }

    fn validate_surface_present(&self, p: &SexDisplaySurfacePresent) -> Result<(), GpuError> {
        let tex = self.textures.get(&p.texture_id).ok_or(GpuError::UnknownTexture(p.texture_id))?;
        if tex.sample_count != 1 {
            return Err(GpuError::InvalidSurfacePresent("cannot present unresolved MSAA texture".into()));
        }
        if !tex.format.is_color() {
            return Err(GpuError::InvalidSurfacePresent("cannot present depth/stencil texture".into()));
        }
        if tex.width != p.width || tex.height != p.height || tex.format != p.format {
            return Err(GpuError::InvalidSurfacePresent("present descriptor mismatches texture".into()));
        }
        if p.zero_copy_dma_buf_handle == 0 {
            return Err(GpuError::InvalidSurfacePresent("zero-copy present requires non-zero DMA-BUF handle".into()));
        }
        Ok(())
    }
}

// ============================================================================
// 8. Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    const PBR_WGSL: &str = r#"
        struct CameraUniform { view_proj: mat4x4<f32>, camera_pos: vec3<f32>, exposure: f32, };
        struct LightData { direction: vec3<f32>, intensity: f32, color: vec3<f32>, roughness_bias: f32, };
        struct VertexInput { @location(0) position: vec3<f32>, @location(1) normal: vec3<f32>, @location(2) uv: vec2<f32>, };
        struct VertexOutput { @builtin(position) clip_pos: vec4<f32>, @location(0) world_normal: vec3<f32>, @location(1) uv: vec2<f32>, };

        @group(0) @binding(0) var<uniform> camera: CameraUniform;
        @group(0) @binding(1) var<storage, read> lights: array<LightData>;
        @group(1) @binding(0) var albedo_tex: texture_2d<f32>;
        @group(1) @binding(1) var albedo_sampler: sampler;

        @vertex fn vs_main(in: VertexInput) -> VertexOutput {
            var out: VertexOutput;
            out.clip_pos = camera.view_proj * vec4<f32>(in.position, 1.0);
            return out;
        }
        @fragment fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
            /* Nested /* comment */ check */
            return vec4<f32>(1.0, 1.0, 1.0, 1.0);
        }
    "#;

    const COMPUTE_WGSL: &str = r#"
        struct Particle { pos: vec3<f32>, mass: f32, vel: vec3<f32>, life: f32, };
        struct SimParams { dt: f32, count: u32, };
        @group(0) @binding(0) var<uniform> params: SimParams;
        @group(0) @binding(1) var<storage, read> particles_in: array<Particle>;
        @group(0) @binding(2) var<storage, read_write> particles_out: array<Particle>;

        @compute @workgroup_size(8, 8, 1)
        fn cs_step(@builtin(global_invocation_id) gid: vec3<u32>) { let idx = gid.x; }
    "#;

    const SIMPLE_VS_FS: &str = r#"
        @vertex fn vs_main() -> @builtin(position) vec4<f32> { return vec4<f32>(0.0); }
        @fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }
    "#;

    fn u32_bytes(words: &[u32]) -> Vec<u8> {
        let mut out = Vec::with_capacity(words.len() * 4);
        for w in words { out.extend_from_slice(&w.to_le_bytes()); }
        out
    }

    fn u16_bytes(words: &[u16]) -> Vec<u8> {
        let mut out = Vec::with_capacity(words.len() * 2);
        for w in words { out.extend_from_slice(&w.to_le_bytes()); }
        out
    }

    fn make_tex(dev: &mut GpuDevice, label: &str, w: u32, h: u32, fmt: TextureFormat, samples: u32) -> TextureId {
        dev.create_texture(GpuTextureDescriptor { label: label.into(), width: w, height: h, format: fmt, sample_count: samples }).unwrap()
    }

    #[test]
    fn test_parse_pbr_vertex_fragment_wgsl() {
        let m = parse_wgsl(PBR_WGSL).expect("PBR WGSL should parse");
        assert_eq!(m.structs.len(), 4);
        assert_eq!(m.bindings.len(), 4);
        assert_eq!(m.entry_points.len(), 2);

        let vs = m.find_entry_point("vs_main", ShaderStage::Vertex).unwrap();
        assert_eq!(vs.input_locations, vec![0, 1, 2]);
        assert_eq!(vs.output_locations, vec![0, 1]);
        let fs = m.find_entry_point("fs_main", ShaderStage::Fragment).unwrap();
        assert_eq!(fs.output_locations, vec![0]);

        assert_eq!(m.bindings[0].address_space, WgslAddressSpace::Uniform);
        assert_eq!(m.bindings[1].address_space, WgslAddressSpace::Storage);
        assert_eq!(m.bindings[1].access_mode, WgslAccessMode::Read);
        assert_eq!(m.bindings[2].ty, WgslType::Texture2d(WgslScalar::F32));
        assert_eq!(m.bindings[3].ty, WgslType::Sampler);
    }

    #[test]
    fn test_parse_compute_wgsl_workgroup_size() {
        let m = parse_wgsl(COMPUTE_WGSL).expect("compute WGSL should parse");
        let cs = m.find_entry_point("cs_step", ShaderStage::Compute).unwrap();
        assert_eq!(cs.workgroup_size, Some([8, 8, 1]));
        assert_eq!(m.bindings[1].access_mode, WgslAccessMode::Read);
        assert_eq!(m.bindings[2].access_mode, WgslAccessMode::ReadWrite);
    }

    #[test]
    fn test_wgsl_struct_alignment_vec3_16byte_and_packing() {
        let src = r#"
            struct AlignedTest { flag: u32, pos: vec3<f32>, scalar_packed: f32, uv: vec2<f32>, tail: vec3<f32>, };
            struct WithMatAndArray { transform: mat4x4<f32>, weights: array<f32, 3>, nested: AlignedTest, };
        "#;
        let m = parse_wgsl(src).unwrap();
        let st = m.struct_layout("AlignedTest").unwrap();
        assert_eq!(st.fields[0].offset, 0);
        assert_eq!((st.fields[1].align, st.fields[1].size, st.fields[1].offset), (16, 12, 16));
        assert_eq!(st.fields[2].offset, 28); // f32 packs tightly after vec3 (16 + 12)
        assert_eq!(st.fields[3].offset, 32);
        assert_eq!(st.fields[4].offset, 48);
        assert_eq!((st.align, st.size), (16, 64));

        let outer = m.struct_layout("WithMatAndArray").unwrap();
        assert_eq!((outer.fields[0].offset, outer.fields[0].size), (0, 64));
        assert_eq!((outer.fields[1].offset, outer.fields[1].size), (64, 12));
        assert_eq!((outer.fields[2].offset, outer.size), (80, 144));
    }

    #[test]
    fn test_duplicate_binding_rejected() {
        let bad = "@group(0) @binding(2) var<uniform> a: vec4<f32>; @group(0) @binding(2) var<storage, read> b: array<f32>;";
        assert_eq!(parse_wgsl(bad).unwrap_err(), WgslError::DuplicateBinding { group: 0, binding: 2 });
    }

    #[test]
    fn test_workgroup_size_limits_rejected() {
        let too_many = "@compute @workgroup_size(16, 16, 2) fn cs_big() {}";
        assert!(matches!(
            parse_wgsl(too_many).unwrap_err(),
            WgslError::WorkgroupLimitExceeded { invocations: 512, max_invocations: 256, .. }
        ));
        let zero_dim = "@compute @workgroup_size(8, 0, 1) fn cs_zero() {}";
        assert!(matches!(parse_wgsl(zero_dim).unwrap_err(), WgslError::InvalidWorkgroupDimension { .. }));
    }

    #[test]
    fn test_bind_group_layout_mismatch_error() {
        let mut dev = GpuDevice::new();
        let shader = dev.create_shader_module(COMPUTE_WGSL).unwrap();
        // binding 2 is read_write in WGSL, but read_only: true in layout
        let bad_bgl = dev.create_bind_group_layout("bad", vec![
            GpuBindGroupLayoutEntry { binding: 0, visibility: ShaderStageFlags::COMPUTE, resource_type: GpuBindingResourceType::UniformBuffer, min_binding_size: 8 },
            GpuBindGroupLayoutEntry { binding: 1, visibility: ShaderStageFlags::COMPUTE, resource_type: GpuBindingResourceType::StorageBuffer { read_only: true }, min_binding_size: 32 },
            GpuBindGroupLayoutEntry { binding: 2, visibility: ShaderStageFlags::COMPUTE, resource_type: GpuBindingResourceType::StorageBuffer { read_only: true }, min_binding_size: 32 },
        ]).unwrap();
        let err = dev.create_compute_pipeline(ComputePipelineDescriptor {
            label: "bad_cs".into(), bind_group_layouts: vec![bad_bgl], module: shader, entry_point: "cs_step".into(),
        }).unwrap_err();
        assert!(matches!(err, GpuError::BindGroupLayoutMismatch { group: 0, binding: 2, .. }));
    }

    #[test]
    fn test_indexed_and_instanced_draw_encoding_and_telemetry() {
        let mut dev = GpuDevice::new();
        let shader = dev.create_shader_module(SIMPLE_VS_FS).unwrap();
        let color = make_tex(&mut dev, "hdr", 1280, 720, TextureFormat::Rgba16Float, 1);
        let pipe = dev.create_render_pipeline(RenderPipelineDescriptor {
            label: "instanced".into(),
            bind_group_layouts: vec![],
            vertex: VertexState {
                module: shader, entry_point: "vs_main".into(),
                buffers: vec![
                    VertexBufferLayout { array_stride: 12, step_mode: VertexStepMode::Vertex, attributes: vec![VertexAttribute { format: VertexFormat::Float32x3, offset: 0, shader_location: 0 }] },
                    VertexBufferLayout { array_stride: 16, step_mode: VertexStepMode::Instance, attributes: vec![VertexAttribute { format: VertexFormat::Float32x4, offset: 0, shader_location: 1 }] },
                ],
            },
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            fragment: Some(FragmentState {
                module: shader, entry_point: "fs_main".into(),
                targets: vec![ColorTargetState { format: TextureFormat::Rgba16Float, blend: Some(BlendState::ALPHA_BLENDING), write_mask: 0xF }],
            }),
        }).unwrap();

        let vb = dev.create_buffer("vb", 4 * 12, BufferUsage::VERTEX);
        let inst_vb = dev.create_buffer("inst", 10 * 16, BufferUsage::VERTEX);
        let ib = dev.create_buffer_with_data("ib", &u16_bytes(&[0, 1, 2, 2, 1, 3]), BufferUsage::INDEX);

        let mut enc = GpuCommandEncoder::new("instanced_frame");
        let mut rp = enc.begin_render_pass(RenderPassDescriptor {
            label: "main".into(),
            color_attachments: vec![RenderPassColorAttachment { texture_id: color, resolve_target: None, load_op: LoadOp::Clear([0.0; 4]), store_op: StoreOp::Store }],
            depth_stencil_attachment: None,
        });
        rp.set_pipeline(pipe);
        rp.set_vertex_buffer(0, vb, 0, None);
        rp.set_vertex_buffer(1, inst_vb, 0, None);
        rp.set_index_buffer(ib, IndexFormat::Uint16, 0, None);
        rp.draw_indexed(6, 10, 0, 0, 0);
        rp.end();

        let tel = dev.submit_and_execute(&enc.finish()).unwrap();
        assert_eq!((tel.draw_calls, tel.indexed_draw_calls, tel.vertices_processed, tel.primitives_assembled), (1, 1, 60, 20));
    }

    #[test]
    fn test_indirect_draw_and_indirect_compute_dispatch() {
        let mut dev = GpuDevice::new();
        let cs_mod = dev.create_shader_module(COMPUTE_WGSL).unwrap();
        let bgl = dev.create_bind_group_layout("cs_bgl", vec![
            GpuBindGroupLayoutEntry { binding: 0, visibility: ShaderStageFlags::COMPUTE, resource_type: GpuBindingResourceType::UniformBuffer, min_binding_size: 8 },
            GpuBindGroupLayoutEntry { binding: 1, visibility: ShaderStageFlags::COMPUTE, resource_type: GpuBindingResourceType::StorageBuffer { read_only: true }, min_binding_size: 32 },
            GpuBindGroupLayoutEntry { binding: 2, visibility: ShaderStageFlags::COMPUTE, resource_type: GpuBindingResourceType::StorageBuffer { read_only: false }, min_binding_size: 32 },
        ]).unwrap();
        let u = dev.create_buffer("u", 256, BufferUsage::UNIFORM);
        let s_in = dev.create_buffer("in", 1024, BufferUsage::STORAGE);
        let s_out = dev.create_buffer("out", 1024, BufferUsage::STORAGE);
        let bg = dev.create_bind_group(bgl, vec![
            GpuBindGroupEntry { binding: 0, resource: GpuBindingResource::Buffer { buffer_id: u, offset: 0, size: 16 } },
            GpuBindGroupEntry { binding: 1, resource: GpuBindingResource::Buffer { buffer_id: s_in, offset: 0, size: 1024 } },
            GpuBindGroupEntry { binding: 2, resource: GpuBindingResource::Buffer { buffer_id: s_out, offset: 0, size: 1024 } },
        ]).unwrap();
        let cs_pipe = dev.create_compute_pipeline(ComputePipelineDescriptor {
            label: "sim".into(), bind_group_layouts: vec![bgl], module: cs_mod, entry_point: "cs_step".into(),
        }).unwrap();

        let cs_ind = dev.create_buffer_with_data("cs_ind", &u32_bytes(&[4, 2, 1]), BufferUsage::INDIRECT);
        let draw_ind = dev.create_buffer_with_data("draw_ind", &u32_bytes(&[9, 2, 0, 0]), BufferUsage::INDIRECT);

        let vs_fs = dev.create_shader_module(SIMPLE_VS_FS).unwrap();
        let rt = make_tex(&mut dev, "rt", 640, 480, TextureFormat::Bgra8UnormSrgb, 1);
        let rp_pipe = dev.create_render_pipeline(RenderPipelineDescriptor {
            label: "ind_rp".into(), bind_group_layouts: vec![],
            vertex: VertexState {
                module: vs_fs, entry_point: "vs_main".into(),
                buffers: vec![VertexBufferLayout { array_stride: 16, step_mode: VertexStepMode::Vertex, attributes: vec![VertexAttribute { format: VertexFormat::Float32x4, offset: 0, shader_location: 0 }] }],
            },
            primitive: PrimitiveState::default(), depth_stencil: None, multisample: MultisampleState::default(),
            fragment: Some(FragmentState { module: vs_fs, entry_point: "fs_main".into(), targets: vec![ColorTargetState { format: TextureFormat::Bgra8UnormSrgb, blend: None, write_mask: 0xF }] }),
        }).unwrap();
        let vb = dev.create_buffer("vb", 9 * 16, BufferUsage::VERTEX);

        let mut enc = GpuCommandEncoder::new("ind_frame");
        {
            let mut cp = enc.begin_compute_pass(ComputePassDescriptor { label: "sim".into() });
            cp.set_pipeline(cs_pipe);
            cp.set_bind_group(0, bg);
            cp.dispatch_workgroups_indirect(cs_ind, 0);
            cp.end();
        }
        {
            let mut rp = enc.begin_render_pass(RenderPassDescriptor {
                label: "draw".into(),
                color_attachments: vec![RenderPassColorAttachment { texture_id: rt, resolve_target: None, load_op: LoadOp::Clear([0.0; 4]), store_op: StoreOp::Store }],
                depth_stencil_attachment: None,
            });
            rp.set_pipeline(rp_pipe);
            rp.set_vertex_buffer(0, vb, 0, None);
            rp.draw_indirect(draw_ind, 0);
            rp.end();
        }
        let tel = dev.submit_and_execute(&enc.finish()).unwrap();
        assert_eq!((tel.workgroups_dispatched, tel.compute_invocations, tel.indirect_draw_calls, tel.vertices_processed), (8, 512, 1, 18));
    }

    #[test]
    fn test_out_of_bounds_draw_and_index_rejected() {
        let mut dev = GpuDevice::new();
        let shader = dev.create_shader_module(SIMPLE_VS_FS).unwrap();
        let tex = make_tex(&mut dev, "t", 64, 64, TextureFormat::Bgra8UnormSrgb, 1);
        let pipe = dev.create_render_pipeline(RenderPipelineDescriptor {
            label: "oob".into(), bind_group_layouts: vec![],
            vertex: VertexState {
                module: shader, entry_point: "vs_main".into(),
                buffers: vec![VertexBufferLayout { array_stride: 16, step_mode: VertexStepMode::Vertex, attributes: vec![VertexAttribute { format: VertexFormat::Float32x4, offset: 0, shader_location: 0 }] }],
            },
            primitive: PrimitiveState::default(), depth_stencil: None, multisample: MultisampleState::default(),
            fragment: Some(FragmentState { module: shader, entry_point: "fs_main".into(), targets: vec![ColorTargetState { format: TextureFormat::Bgra8UnormSrgb, blend: None, write_mask: 0xF }] }),
        }).unwrap();

        let vb = dev.create_buffer("small_vb", 3 * 16, BufferUsage::VERTEX);
        let mut enc = GpuCommandEncoder::new("oob");
        let mut rp = enc.begin_render_pass(RenderPassDescriptor {
            label: "oob".into(),
            color_attachments: vec![RenderPassColorAttachment { texture_id: tex, resolve_target: None, load_op: LoadOp::Load, store_op: StoreOp::Store }],
            depth_stencil_attachment: None,
        });
        rp.set_pipeline(pipe);
        rp.set_vertex_buffer(0, vb, 0, None);
        rp.draw(6, 1, 0, 0);
        rp.end();
        assert!(matches!(dev.submit_and_execute(&enc.finish()).unwrap_err(), GpuError::DrawOutOfBounds(_)));

        let ib = dev.create_buffer_with_data("bad_ib", &u32_bytes(&[0, 1, 5]), BufferUsage::INDEX);
        let mut enc2 = GpuCommandEncoder::new("oob_idx");
        let mut rp2 = enc2.begin_render_pass(RenderPassDescriptor {
            label: "oob_idx".into(),
            color_attachments: vec![RenderPassColorAttachment { texture_id: tex, resolve_target: None, load_op: LoadOp::Load, store_op: StoreOp::Store }],
            depth_stencil_attachment: None,
        });
        rp2.set_pipeline(pipe);
        rp2.set_vertex_buffer(0, vb, 0, None);
        rp2.set_index_buffer(ib, IndexFormat::Uint32, 0, None);
        rp2.draw_indexed(3, 1, 0, 0, 0);
        rp2.end();
        assert!(matches!(dev.submit_and_execute(&enc2.finish()).unwrap_err(), GpuError::DrawOutOfBounds(_)));
    }

    #[test]
    fn test_msaa_4x_depth_stencil_alpha_blend_and_invalid_sample_count() {
        let mut dev = GpuDevice::new();
        assert_eq!(
            dev.create_texture(GpuTextureDescriptor { label: "bad".into(), width: 100, height: 100, format: TextureFormat::Bgra8UnormSrgb, sample_count: 2 }).unwrap_err(),
            GpuError::InvalidSampleCount(2)
        );

        let msaa_c = make_tex(&mut dev, "msaa4_c", 1920, 1080, TextureFormat::Bgra8UnormSrgb, 4);
        let resolve_c = make_tex(&mut dev, "swap_1x", 1920, 1080, TextureFormat::Bgra8UnormSrgb, 1);
        let msaa_d = make_tex(&mut dev, "msaa4_d", 1920, 1080, TextureFormat::Depth24PlusStencil8, 4);
        let shader = dev.create_shader_module(SIMPLE_VS_FS).unwrap();

        let pipe = dev.create_render_pipeline(RenderPipelineDescriptor {
            label: "msaa4".into(), bind_group_layouts: vec![],
            vertex: VertexState { module: shader, entry_point: "vs_main".into(), buffers: vec![] },
            primitive: PrimitiveState::default(),
            depth_stencil: Some(DepthStencilState {
                format: TextureFormat::Depth24PlusStencil8, depth_write_enabled: true, depth_compare: CompareFunction::Less,
                stencil_front: StencilFaceState::default(), stencil_back: StencilFaceState::default(), stencil_read_mask: 0xFF, stencil_write_mask: 0xFF,
            }),
            multisample: MultisampleState { count: 4, mask: !0, alpha_to_coverage_enabled: false },
            fragment: Some(FragmentState {
                module: shader, entry_point: "fs_main".into(),
                targets: vec![ColorTargetState { format: TextureFormat::Bgra8UnormSrgb, blend: Some(BlendState::ALPHA_BLENDING), write_mask: 0xF }],
            }),
        }).unwrap();

        let mut enc = GpuCommandEncoder::new("msaa_pass");
        {
            let mut rp = enc.begin_render_pass(RenderPassDescriptor {
                label: "msaa_depth".into(),
                color_attachments: vec![RenderPassColorAttachment { texture_id: msaa_c, resolve_target: Some(resolve_c), load_op: LoadOp::Clear([0.05, 0.05, 0.1, 1.0]), store_op: StoreOp::Discard }],
                depth_stencil_attachment: Some(RenderPassDepthStencilAttachment { texture_id: msaa_d, depth_clear_value: 1.0, depth_store_op: StoreOp::Discard, stencil_clear_value: 0, stencil_store_op: StoreOp::Discard }),
            });
            rp.set_pipeline(pipe);
            rp.set_viewport(0.0, 0.0, 1920.0, 1080.0, 0.0, 1.0);
            rp.set_scissor_rect(0, 0, 1920, 1080);
            rp.draw(3, 1, 0, 0);
            rp.end();
        }
        enc.present_surface(SexDisplaySurfacePresent {
            surface_id: 1, texture_id: resolve_c, width: 1920, height: 1080,
            format: TextureFormat::Bgra8UnormSrgb, frame_index: 42, vsync: true, zero_copy_dma_buf_handle: 0xDEAD_BEEF_0042,
        });

        let tel = dev.submit_and_execute(&enc.finish()).unwrap();
        assert_eq!((tel.render_passes_executed, tel.primitives_assembled, tel.estimated_fragments), (1, 1, 64));
        assert_eq!(tel.surfaces_presented[0].zero_copy_dma_buf_handle, 0xDEAD_BEEF_0042);
    }

    #[test]
    fn test_zero_copy_present_rejects_unresolved_msaa_and_zero_handle() {
        let mut dev = GpuDevice::new();
        let msaa = make_tex(&mut dev, "msaa", 800, 600, TextureFormat::Bgra8UnormSrgb, 4);
        let swap = make_tex(&mut dev, "swap", 800, 600, TextureFormat::Bgra8UnormSrgb, 1);

        let mut enc1 = GpuCommandEncoder::new("bad_msaa");
        enc1.present_surface(SexDisplaySurfacePresent {
            surface_id: 1, texture_id: msaa, width: 800, height: 600,
            format: TextureFormat::Bgra8UnormSrgb, frame_index: 1, vsync: true, zero_copy_dma_buf_handle: 0x1234,
        });
        assert!(matches!(dev.submit_and_execute(&enc1.finish()).unwrap_err(), GpuError::InvalidSurfacePresent(_)));

        let mut enc2 = GpuCommandEncoder::new("zero_handle");
        enc2.present_surface(SexDisplaySurfacePresent {
            surface_id: 1, texture_id: swap, width: 800, height: 600,
            format: TextureFormat::Bgra8UnormSrgb, frame_index: 2, vsync: false, zero_copy_dma_buf_handle: 0,
        });
        assert!(matches!(dev.submit_and_execute(&enc2.finish()).unwrap_err(), GpuError::InvalidSurfacePresent(_)));
    }

    #[test]
    fn test_full_pbr_pipeline_with_two_bind_groups_and_present() {
        let mut dev = GpuDevice::new();
        let pbr = dev.create_shader_module(PBR_WGSL).unwrap();
        let bgl0 = dev.create_bind_group_layout("scene", vec![
            GpuBindGroupLayoutEntry { binding: 0, visibility: ShaderStageFlags::VERTEX_FRAGMENT, resource_type: GpuBindingResourceType::UniformBuffer, min_binding_size: 80 },
            GpuBindGroupLayoutEntry { binding: 1, visibility: ShaderStageFlags::VERTEX_FRAGMENT, resource_type: GpuBindingResourceType::StorageBuffer { read_only: true }, min_binding_size: 32 },
        ]).unwrap();
        let bgl1 = dev.create_bind_group_layout("mat", vec![
            GpuBindGroupLayoutEntry { binding: 0, visibility: ShaderStageFlags::VERTEX_FRAGMENT, resource_type: GpuBindingResourceType::Texture2d, min_binding_size: 0 },
            GpuBindGroupLayoutEntry { binding: 1, visibility: ShaderStageFlags::VERTEX_FRAGMENT, resource_type: GpuBindingResourceType::Sampler, min_binding_size: 0 },
        ]).unwrap();

        let cam = dev.create_buffer("cam", 256, BufferUsage::UNIFORM.union(BufferUsage::COPY_DST));
        dev.write_buffer(cam, 0, &[0u8; 80]).unwrap();
        let lights = dev.create_buffer("lights", 512, BufferUsage::STORAGE);
        let albedo = make_tex(&mut dev, "albedo", 512, 512, TextureFormat::Rgba8UnormSrgb, 1);
        let sampler = dev.create_sampler("linear");

        let bg0 = dev.create_bind_group(bgl0, vec![
            GpuBindGroupEntry { binding: 0, resource: GpuBindingResource::Buffer { buffer_id: cam, offset: 0, size: 80 } },
            GpuBindGroupEntry { binding: 1, resource: GpuBindingResource::Buffer { buffer_id: lights, offset: 0, size: 512 } },
        ]).unwrap();
        let bg1 = dev.create_bind_group(bgl1, vec![
            GpuBindGroupEntry { binding: 0, resource: GpuBindingResource::TextureView { texture_id: albedo } },
            GpuBindGroupEntry { binding: 1, resource: GpuBindingResource::Sampler { sampler_id: sampler } },
        ]).unwrap();

        let swap = make_tex(&mut dev, "swap", 1280, 720, TextureFormat::Bgra8UnormSrgb, 1);
        let depth = make_tex(&mut dev, "depth", 1280, 720, TextureFormat::Depth24PlusStencil8, 1);
        let pipe = dev.create_render_pipeline(RenderPipelineDescriptor {
            label: "pbr".into(), bind_group_layouts: vec![bgl0, bgl1],
            vertex: VertexState {
                module: pbr, entry_point: "vs_main".into(),
                buffers: vec![VertexBufferLayout {
                    array_stride: 32, step_mode: VertexStepMode::Vertex,
                    attributes: vec![
                        VertexAttribute { format: VertexFormat::Float32x3, offset: 0, shader_location: 0 },
                        VertexAttribute { format: VertexFormat::Float32x3, offset: 12, shader_location: 1 },
                        VertexAttribute { format: VertexFormat::Float32x2, offset: 24, shader_location: 2 },
                    ],
                }],
            },
            primitive: PrimitiveState::default(),
            depth_stencil: Some(DepthStencilState {
                format: TextureFormat::Depth24PlusStencil8, depth_write_enabled: true, depth_compare: CompareFunction::LessEqual,
                stencil_front: StencilFaceState::default(), stencil_back: StencilFaceState::default(), stencil_read_mask: 0, stencil_write_mask: 0,
            }),
            multisample: MultisampleState::default(),
            fragment: Some(FragmentState { module: pbr, entry_point: "fs_main".into(), targets: vec![ColorTargetState { format: TextureFormat::Bgra8UnormSrgb, blend: None, write_mask: 0xF }] }),
        }).unwrap();

        let vb = dev.create_buffer("mesh", 36 * 32, BufferUsage::VERTEX);
        let mut enc = GpuCommandEncoder::new("pbr_frame");
        {
            let mut rp = enc.begin_render_pass(RenderPassDescriptor {
                label: "pbr".into(),
                color_attachments: vec![RenderPassColorAttachment { texture_id: swap, resolve_target: None, load_op: LoadOp::Clear([0.1, 0.1, 0.12, 1.0]), store_op: StoreOp::Store }],
                depth_stencil_attachment: Some(RenderPassDepthStencilAttachment { texture_id: depth, depth_clear_value: 1.0, depth_store_op: StoreOp::Store, stencil_clear_value: 0, stencil_store_op: StoreOp::Discard }),
            });
            rp.set_pipeline(pipe);
            rp.set_bind_group(0, bg0);
            rp.set_bind_group(1, bg1);
            rp.set_vertex_buffer(0, vb, 0, None);
            rp.draw(36, 1, 0, 0);
            rp.end();
        }
        enc.present_surface(SexDisplaySurfacePresent {
            surface_id: 7, texture_id: swap, width: 1280, height: 720,
            format: TextureFormat::Bgra8UnormSrgb, frame_index: 100, vsync: true, zero_copy_dma_buf_handle: 0xCAFE_BABE_0100,
        });

        let tel = dev.submit_and_execute(&enc.finish()).unwrap();
        assert_eq!((tel.render_passes_executed, tel.vertices_processed, tel.primitives_assembled, tel.surfaces_presented.len()), (1, 36, 12, 1));
    }

    #[test]
    fn test_missing_bind_group_and_unaligned_uniform_rejected() {
        let mut dev = GpuDevice::new();
        let bgl = dev.create_bind_group_layout("u_bgl", vec![
            GpuBindGroupLayoutEntry { binding: 0, visibility: ShaderStageFlags::COMPUTE, resource_type: GpuBindingResourceType::UniformBuffer, min_binding_size: 16 },
        ]).unwrap();
        let u = dev.create_buffer("u", 512, BufferUsage::UNIFORM);
        assert!(matches!(
            dev.create_bind_group(bgl, vec![GpuBindGroupEntry { binding: 0, resource: GpuBindingResource::Buffer { buffer_id: u, offset: 64, size: 16 } }]).unwrap_err(),
            GpuError::UnalignedBufferOffset { required_alignment: 256, .. }
        ));

        let cs = dev.create_shader_module("@group(0) @binding(0) var<uniform> u: vec4<f32>; @compute @workgroup_size(4) fn cs_main() {}").unwrap();
        let pipe = dev.create_compute_pipeline(ComputePipelineDescriptor {
            label: "cs".into(), bind_group_layouts: vec![bgl], module: cs, entry_point: "cs_main".into(),
        }).unwrap();
        let mut enc = GpuCommandEncoder::new("missing_bg");
        let mut cp = enc.begin_compute_pass(ComputePassDescriptor { label: "cp".into() });
        cp.set_pipeline(pipe);
        cp.dispatch_workgroups(1, 1, 1);
        cp.end();
        assert_eq!(dev.submit_and_execute(&enc.finish()).unwrap_err(), GpuError::MissingBindGroup { group: 0 });
    }

    #[test]
    fn test_runtime_sized_array_must_be_last_struct_member() {
        let bad = "struct Broken { items: array<f32>, trailing: u32, };";
        assert!(matches!(parse_wgsl(bad).unwrap_err(), WgslError::RuntimeArrayNotLast { .. }));
    }
}
