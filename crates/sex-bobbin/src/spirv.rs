// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! SPIR-V modules: reading the words a Vulkan program hands to `vkCreateShaderModule`,
//! and a small builder that writes them (for tests, and for kernels SexOS generates).
//!
//! Opcodes and enums are from Khronos' `spirv.core.grammar.json` (MIT-style licence).

use alloc::vec::Vec;

pub const MAGIC: u32 = 0x0723_0203;

pub mod op {
    pub const SOURCE_CONTINUED: u16 = 2;
    pub const SOURCE: u16 = 3;
    pub const SOURCE_EXTENSION: u16 = 4;
    pub const NAME: u16 = 5;
    pub const MEMBER_NAME: u16 = 6;
    pub const LINE: u16 = 8;
    pub const NO_LINE: u16 = 317;
    pub const EXT_INST_IMPORT: u16 = 11;
    pub const MEMORY_MODEL: u16 = 14;
    pub const ENTRY_POINT: u16 = 15;
    pub const EXECUTION_MODE: u16 = 16;
    pub const CAPABILITY: u16 = 17;
    pub const TYPE_VOID: u16 = 19;
    pub const TYPE_BOOL: u16 = 20;
    pub const TYPE_INT: u16 = 21;
    pub const TYPE_FLOAT: u16 = 22;
    pub const TYPE_VECTOR: u16 = 23;
    pub const TYPE_ARRAY: u16 = 28;
    pub const TYPE_RUNTIME_ARRAY: u16 = 29;
    pub const TYPE_STRUCT: u16 = 30;
    pub const TYPE_POINTER: u16 = 32;
    pub const TYPE_FUNCTION: u16 = 33;
    pub const CONSTANT_TRUE: u16 = 41;
    pub const CONSTANT_FALSE: u16 = 42;
    pub const CONSTANT: u16 = 43;
    pub const FUNCTION: u16 = 54;
    pub const FUNCTION_PARAMETER: u16 = 55;
    pub const FUNCTION_END: u16 = 56;
    pub const FUNCTION_CALL: u16 = 57;
    pub const CONSTANT_COMPOSITE: u16 = 44;
    pub const CONVERT_U_TO_F: u16 = 112;
    pub const RETURN_VALUE: u16 = 254;
    pub const VARIABLE: u16 = 59;
    pub const LOAD: u16 = 61;
    pub const STORE: u16 = 62;
    pub const ACCESS_CHAIN: u16 = 65;
    pub const IN_BOUNDS_ACCESS_CHAIN: u16 = 66;
    pub const DECORATE: u16 = 71;
    pub const MEMBER_DECORATE: u16 = 72;
    pub const COMPOSITE_EXTRACT: u16 = 81;
    pub const BITCAST: u16 = 124;
    pub const I_ADD: u16 = 128;
    pub const F_ADD: u16 = 129;
    pub const I_SUB: u16 = 130;
    pub const F_SUB: u16 = 131;
    pub const I_MUL: u16 = 132;
    pub const U_DIV: u16 = 134;
    pub const U_MOD: u16 = 137;
    pub const F_DIV: u16 = 136;
    pub const LOOP_MERGE: u16 = 246;
    pub const CONTROL_BARRIER: u16 = 224;
    pub const GROUP_NON_UNIFORM_F_ADD: u16 = 350;
    pub const F_MUL: u16 = 133;
    pub const SHIFT_RIGHT_LOGICAL: u16 = 194;
    pub const SHIFT_RIGHT_ARITHMETIC: u16 = 195;
    pub const SHIFT_LEFT_LOGICAL: u16 = 196;
    pub const BITWISE_OR: u16 = 197;
    pub const BITWISE_XOR: u16 = 198;
    pub const BITWISE_AND: u16 = 199;
    pub const I_EQUAL: u16 = 170;
    pub const I_NOT_EQUAL: u16 = 171;
    pub const U_GREATER_THAN: u16 = 172;
    pub const S_GREATER_THAN: u16 = 173;
    pub const U_GREATER_THAN_EQUAL: u16 = 174;
    pub const S_GREATER_THAN_EQUAL: u16 = 175;
    pub const U_LESS_THAN: u16 = 176;
    pub const S_LESS_THAN: u16 = 177;
    pub const U_LESS_THAN_EQUAL: u16 = 178;
    pub const S_LESS_THAN_EQUAL: u16 = 179;
    pub const F_ORD_LESS_THAN: u16 = 184;
    pub const F_ORD_GREATER_THAN: u16 = 186;
    pub const EXT_INST: u16 = 12;
    pub const SELECTION_MERGE: u16 = 247;
    pub const LABEL: u16 = 248;
    pub const BRANCH: u16 = 249;
    pub const BRANCH_CONDITIONAL: u16 = 250;
    pub const RETURN: u16 = 253;
}

pub mod storage {
    pub const UNIFORM_CONSTANT: u32 = 0;
    pub const INPUT: u32 = 1;
    pub const UNIFORM: u32 = 2;
    pub const WORKGROUP: u32 = 4;
    pub const FUNCTION: u32 = 7;
    pub const PUSH_CONSTANT: u32 = 9;
    pub const STORAGE_BUFFER: u32 = 12;
}

pub mod deco {
    pub const BLOCK: u32 = 2;
    pub const BUFFER_BLOCK: u32 = 3;
    pub const ARRAY_STRIDE: u32 = 6;
    pub const BUILT_IN: u32 = 11;
    pub const BINDING: u32 = 33;
    pub const DESCRIPTOR_SET: u32 = 34;
    pub const OFFSET: u32 = 35;
}

pub mod builtin {
    pub const NUM_WORKGROUPS: u32 = 24;
    pub const WORKGROUP_ID: u32 = 26;
    pub const LOCAL_INVOCATION_ID: u32 = 27;
    pub const GLOBAL_INVOCATION_ID: u32 = 28;
    pub const SUBGROUP_LOCAL_INVOCATION_ID: u32 = 41;
}

pub const EXEC_MODEL_GL_COMPUTE: u32 = 5;
pub const EXEC_MODE_LOCAL_SIZE: u32 = 17;
/// GLSL.std.450 `Sin` and `Cos`.
pub const GLSL_SIN: u32 = 13;
pub const GLSL_COS: u32 = 14;
pub const GLSL_EXP: u32 = 27;
pub const GLSL_INVERSE_SQRT: u32 = 32;
pub const GLSL_FMAX: u32 = 40;
/// GLSL.std.450 `Fma`.
pub const GLSL_FMA: u32 = 50;
/// GLSL.std.450 `UnpackHalf2x16`.
pub const GLSL_UNPACK_HALF_2X16: u32 = 62;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    BadMagic,
    Truncated,
    NoComputeEntry,
    Unsupported(u16),
    BadId(u32),
    Shape(&'static str),
}

/// One instruction: opcode and its operand words.
#[derive(Clone, Copy, Debug)]
pub struct Inst<'a> {
    pub op: u16,
    pub args: &'a [u32],
}

/// The header and the instruction stream, checked for length.
pub struct Module<'a> {
    pub version: u32,
    pub bound: u32,
    words: &'a [u32],
}

impl<'a> Module<'a> {
    pub fn parse(words: &'a [u32]) -> Result<Module<'a>, Error> {
        if words.len() < 5 {
            return Err(Error::Truncated);
        }
        if words[0] != MAGIC {
            return Err(Error::BadMagic);
        }
        let m = Module { version: words[1], bound: words[3], words };
        // Walk once so later iteration never needs to fail.
        let mut i = 5;
        while i < words.len() {
            let n = (words[i] >> 16) as usize;
            if n == 0 || i + n > words.len() {
                return Err(Error::Truncated);
            }
            i += n;
        }
        Ok(m)
    }

    pub fn insts(&self) -> impl Iterator<Item = Inst<'a>> + '_ {
        let words = self.words;
        let mut i = 5;
        core::iter::from_fn(move || {
            if i >= words.len() {
                return None;
            }
            let w = words[i];
            let n = (w >> 16) as usize;
            let inst = Inst { op: (w & 0xffff) as u16, args: &words[i + 1..i + n] };
            i += n;
            Some(inst)
        })
    }
}

/// Bytes as handed to `vkCreateShaderModule` (little-endian words).
pub fn words_from_bytes(b: &[u8]) -> Option<Vec<u32>> {
    if b.len() % 4 != 0 {
        return None;
    }
    Some(b.chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect())
}

/// Writes SPIR-V. Ids are handed out in order from 1.
pub struct Builder {
    next: u32,
    pub head: Vec<u32>,
    pub annotations: Vec<u32>,
    pub globals: Vec<u32>,
    pub body: Vec<u32>,
}

impl Default for Builder {
    fn default() -> Self {
        Self::new()
    }
}

impl Builder {
    pub fn new() -> Builder {
        Builder { next: 1, head: Vec::new(), annotations: Vec::new(), globals: Vec::new(), body: Vec::new() }
    }
    pub fn id(&mut self) -> u32 {
        let id = self.next;
        self.next += 1;
        id
    }
    fn emit(dst: &mut Vec<u32>, op: u16, args: &[u32]) {
        dst.push((((args.len() + 1) as u32) << 16) | op as u32);
        dst.extend_from_slice(args);
    }
    pub fn head(&mut self, op: u16, args: &[u32]) {
        Self::emit(&mut self.head, op, args)
    }
    pub fn deco(&mut self, op: u16, args: &[u32]) {
        Self::emit(&mut self.annotations, op, args)
    }
    pub fn global(&mut self, op: u16, args: &[u32]) {
        Self::emit(&mut self.globals, op, args)
    }
    pub fn code(&mut self, op: u16, args: &[u32]) {
        Self::emit(&mut self.body, op, args)
    }
    /// Defines a new id with `op result_type? id args...` in the globals section.
    pub fn ty(&mut self, op: u16, args: &[u32]) -> u32 {
        let id = self.id();
        let mut a = Vec::with_capacity(args.len() + 1);
        a.push(id);
        a.extend_from_slice(args);
        self.global(op, &a);
        id
    }
    pub fn constant(&mut self, ty: u32, value: u32) -> u32 {
        let id = self.id();
        self.global(op::CONSTANT, &[ty, id, value]);
        id
    }
    /// A body instruction with result type and result id.
    pub fn val(&mut self, op: u16, ty: u32, args: &[u32]) -> u32 {
        let id = self.id();
        let mut a = Vec::with_capacity(args.len() + 2);
        a.push(ty);
        a.push(id);
        a.extend_from_slice(args);
        self.code(op, &a);
        id
    }
    pub fn finish(self) -> Vec<u32> {
        let mut out = alloc::vec![MAGIC, 0x0001_0300, 0, self.next, 0];
        out.extend(self.head);
        out.extend(self.annotations);
        out.extend(self.globals);
        out.extend(self.body);
        out
    }
}

/// Packs a literal string the way SPIR-V does (nul-terminated, word-padded).
pub fn string_words(s: &str) -> Vec<u32> {
    let mut b: Vec<u8> = s.as_bytes().to_vec();
    b.push(0);
    while b.len() % 4 != 0 {
        b.push(0);
    }
    b.chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}
