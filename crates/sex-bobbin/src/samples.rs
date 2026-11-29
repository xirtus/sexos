// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Sample compute shaders as SPIR-V, written with [`crate::spirv::Builder`] the way
//! glslang emits the GLSL in each comment. Tests, the CI oracle and Satin's simulated
//! GPU all run these.

use alloc::vec;
use alloc::vec::Vec;

use crate::spirv::{builtin, deco, op, storage, string_words, Builder, EXEC_MODEL_GL_COMPUTE, EXEC_MODE_LOCAL_SIZE, GLSL_FMA};

pub struct Common {
    pub b: Builder,
    pub main: u32,
    pub uint: u32,
    pub float: u32,
    pub boolean: u32,
    pub c0: u32,
    pub gid: u32,
    pub ptr_in_uint: u32,
    pub ptr_pc: u32,
    pub ptr_sb_scalar: [u32; 2],
    pub glsl: u32,
}

/// Header, types, `gl_GlobalInvocationID`, and `local_size_x = lx`.
pub fn common(lx: u32) -> Common {
    let mut b = Builder::new();
    let main = b.id();
    let glsl = b.id();
    let gid = b.id();
    b.head(op::CAPABILITY, &[1]);
    let mut ext = vec![glsl];
    ext.extend(string_words("GLSL.std.450"));
    b.head(op::EXT_INST_IMPORT, &ext);
    b.head(op::MEMORY_MODEL, &[0, 1]);
    let mut ep = vec![EXEC_MODEL_GL_COMPUTE, main];
    ep.extend(string_words("main"));
    ep.push(gid);
    b.head(op::ENTRY_POINT, &ep);
    b.head(op::EXECUTION_MODE, &[main, EXEC_MODE_LOCAL_SIZE, lx, 1, 1]);
    b.deco(op::DECORATE, &[gid, deco::BUILT_IN, builtin::GLOBAL_INVOCATION_ID]);
    let void = b.ty(op::TYPE_VOID, &[]);
    let _fnty = b.ty(op::TYPE_FUNCTION, &[void]);
    let uint = b.ty(op::TYPE_INT, &[32, 0]);
    let float = b.ty(op::TYPE_FLOAT, &[32]);
    let boolean = b.ty(op::TYPE_BOOL, &[]);
    let v3 = b.ty(op::TYPE_VECTOR, &[uint, 3]);
    let ptr_in_v3 = b.ty(op::TYPE_POINTER, &[storage::INPUT, v3]);
    let ptr_in_uint = b.ty(op::TYPE_POINTER, &[storage::INPUT, uint]);
    b.global(op::VARIABLE, &[ptr_in_v3, gid, storage::INPUT]);
    let ptr_pc = b.ty(op::TYPE_POINTER, &[storage::PUSH_CONSTANT, uint]);
    let ptr_sb_u = b.ty(op::TYPE_POINTER, &[storage::STORAGE_BUFFER, uint]);
    let ptr_sb_f = b.ty(op::TYPE_POINTER, &[storage::STORAGE_BUFFER, float]);
    let c0 = b.constant(uint, 0);
    Common { b, main, uint, float, boolean, c0, gid, ptr_in_uint, ptr_pc, ptr_sb_scalar: [ptr_sb_u, ptr_sb_f], glsl }
}

/// `layout(binding = n) buffer { T data[]; }` for T = uint (0) or float (1).
fn buffer(c: &mut Common, binding: u32, float: bool) -> u32 {
    let elem = if float { c.float } else { c.uint };
    let rta = c.b.ty(op::TYPE_RUNTIME_ARRAY, &[elem]);
    c.b.deco(op::DECORATE, &[rta, deco::ARRAY_STRIDE, 4]);
    let st = c.b.ty(op::TYPE_STRUCT, &[rta]);
    c.b.deco(op::DECORATE, &[st, deco::BLOCK]);
    c.b.deco(op::MEMBER_DECORATE, &[st, 0, deco::OFFSET, 0]);
    let ptr = c.b.ty(op::TYPE_POINTER, &[storage::STORAGE_BUFFER, st]);
    let var = c.b.id();
    c.b.global(op::VARIABLE, &[ptr, var, storage::STORAGE_BUFFER]);
    c.b.deco(op::DECORATE, &[var, deco::DESCRIPTOR_SET, 0]);
    c.b.deco(op::DECORATE, &[var, deco::BINDING, binding]);
    var
}

/// `layout(push_constant) uniform { T m0; T m1; ... }`, all 32-bit.
fn push_block(c: &mut Common, members: &[u32]) -> u32 {
    let st = c.b.ty(op::TYPE_STRUCT, members);
    c.b.deco(op::DECORATE, &[st, deco::BLOCK]);
    for (n, _) in members.iter().enumerate() {
        c.b.deco(op::MEMBER_DECORATE, &[st, n as u32, deco::OFFSET, 4 * n as u32]);
    }
    let ptr = c.b.ty(op::TYPE_POINTER, &[storage::PUSH_CONSTANT, st]);
    let var = c.b.id();
    c.b.global(op::VARIABLE, &[ptr, var, storage::PUSH_CONSTANT]);
    var
}

pub fn begin(c: &mut Common) {
    let void = 4; // TYPE_VOID is the 4th id handed out by `common`
    let fnty = 5;
    let main = c.main;
    c.b.code(op::FUNCTION, &[void, main, 0, fnty]);
    let l = c.b.id();
    c.b.code(op::LABEL, &[l]);
}

fn gid_x(c: &mut Common) -> u32 {
    let (p_in, gid, c0, uint) = (c.ptr_in_uint, c.gid, c.c0, c.uint);
    let p = c.b.val(op::ACCESS_CHAIN, p_in, &[gid, c0]);
    c.b.val(op::LOAD, uint, &[p])
}

/// `if (i >= pc.m) return;`
fn guard(c: &mut Common, pc: u32, member: u32, i: u32) {
    let (ptr_pc, uint, boolean) = (c.ptr_pc, c.uint, c.boolean);
    let k = c.b.constant(uint, member);
    let p = c.b.val(op::ACCESS_CHAIN, ptr_pc, &[pc, k]);
    let n = c.b.val(op::LOAD, uint, &[p]);
    let cond = c.b.val(op::U_GREATER_THAN_EQUAL, boolean, &[i, n]);
    let ret = c.b.id();
    let merge = c.b.id();
    c.b.code(op::SELECTION_MERGE, &[merge, 0]);
    c.b.code(op::BRANCH_CONDITIONAL, &[cond, ret, merge]);
    c.b.code(op::LABEL, &[ret]);
    c.b.code(op::RETURN, &[]);
    c.b.code(op::LABEL, &[merge]);
}

fn elem(c: &mut Common, buf: u32, i: u32, float: bool) -> u32 {
    let ptr = c.ptr_sb_scalar[float as usize];
    let c0 = c.c0;
    c.b.val(op::ACCESS_CHAIN, ptr, &[buf, c0, i])
}

pub fn end(mut c: Common) -> Vec<u32> {
    c.b.code(op::RETURN, &[]);
    c.b.code(op::FUNCTION_END, &[]);
    c.b.finish()
}

/// ```glsl
/// layout(local_size_x = 64) in;
/// layout(binding = 0) buffer A { float a[]; }; // and B, C
/// layout(push_constant) uniform P { uint n; };
/// void main() { uint i = gl_GlobalInvocationID.x; if (i >= n) return; c[i] = a[i] + b[i]; }
/// ```
pub fn vector_add() -> Vec<u32> {
    let mut c = common(64);
    let a = buffer(&mut c, 0, true);
    let b = buffer(&mut c, 1, true);
    let out = buffer(&mut c, 2, true);
    let uint = c.uint;
    let pc = push_block(&mut c, &[uint]);
    begin(&mut c);
    let i = gid_x(&mut c);
    guard(&mut c, pc, 0, i);
    let float = c.float;
    let pa = elem(&mut c, a, i, true);
    let va = c.b.val(op::LOAD, float, &[pa]);
    let pb = elem(&mut c, b, i, true);
    let vb = c.b.val(op::LOAD, float, &[pb]);
    let s = c.b.val(op::F_ADD, float, &[va, vb]);
    let po = elem(&mut c, out, i, true);
    c.b.code(op::STORE, &[po, s]);
    end(c)
}

/// ```glsl
/// layout(local_size_x = 128) in;
/// layout(binding = 0) buffer X { float x[]; }; layout(binding = 1) buffer Y { float y[]; };
/// layout(push_constant) uniform P { uint n; float a; };
/// void main() { uint i = gl_GlobalInvocationID.x; if (i >= n) return; y[i] = fma(a, x[i], y[i]); }
/// ```
pub fn saxpy() -> Vec<u32> {
    let mut c = common(128);
    let x = buffer(&mut c, 0, true);
    let y = buffer(&mut c, 1, true);
    let (uint, float) = (c.uint, c.float);
    let pc = push_block(&mut c, &[uint, float]);
    let ptr_pc_f = c.b.ty(op::TYPE_POINTER, &[storage::PUSH_CONSTANT, float]);
    let one = c.b.constant(uint, 1);
    begin(&mut c);
    let i = gid_x(&mut c);
    guard(&mut c, pc, 0, i);
    let pa = c.b.val(op::ACCESS_CHAIN, ptr_pc_f, &[pc, one]);
    let a = c.b.val(op::LOAD, float, &[pa]);
    let px = elem(&mut c, x, i, true);
    let vx = c.b.val(op::LOAD, float, &[px]);
    let py = elem(&mut c, y, i, true);
    let vy = c.b.val(op::LOAD, float, &[py]);
    let glsl = c.glsl;
    let r = c.b.val(op::EXT_INST, float, &[glsl, GLSL_FMA, a, vx, vy]);
    let py2 = elem(&mut c, y, i, true);
    c.b.code(op::STORE, &[py2, r]);
    end(c)
}

/// Integer ops: `o[i] = ((x[i] << 3) ^ (x[i] >> 1)) & 0xff | (x[i] * 7 - 5)`.
pub fn int_mix() -> Vec<u32> {
    let mut c = common(32);
    let x = buffer(&mut c, 0, false);
    let o = buffer(&mut c, 1, false);
    let uint = c.uint;
    let k3 = c.b.constant(uint, 3);
    let k1 = c.b.constant(uint, 1);
    let kff = c.b.constant(uint, 0xff);
    let k7 = c.b.constant(uint, 7);
    let k5 = c.b.constant(uint, 5);
    begin(&mut c);
    let i = gid_x(&mut c);
    let px = elem(&mut c, x, i, false);
    let v = c.b.val(op::LOAD, uint, &[px]);
    let s1 = c.b.val(op::SHIFT_LEFT_LOGICAL, uint, &[v, k3]);
    let s2 = c.b.val(op::SHIFT_RIGHT_LOGICAL, uint, &[v, k1]);
    let x1 = c.b.val(op::BITWISE_XOR, uint, &[s1, s2]);
    let a1 = c.b.val(op::BITWISE_AND, uint, &[x1, kff]);
    let m = c.b.val(op::I_MUL, uint, &[v, k7]);
    let d = c.b.val(op::I_SUB, uint, &[m, k5]);
    let r = c.b.val(op::BITWISE_OR, uint, &[a1, d]);
    let po = elem(&mut c, o, i, false);
    c.b.code(op::STORE, &[po, r]);
    end(c)
}

/// Unsigned division: `o[i] = a[i] / b[i]; o[i + 64] = a[i] % b[i];` (64 threads).
pub fn udiv_umod() -> Vec<u32> {
    let mut c = common(64);
    let a = buffer(&mut c, 0, false);
    let b = buffer(&mut c, 1, false);
    let o = buffer(&mut c, 2, false);
    let uint = c.uint;
    let k64 = c.b.constant(uint, 64);
    begin(&mut c);
    let i = gid_x(&mut c);
    let pa = elem(&mut c, a, i, false);
    let x = c.b.val(op::LOAD, uint, &[pa]);
    let pb = elem(&mut c, b, i, false);
    let y = c.b.val(op::LOAD, uint, &[pb]);
    let q = c.b.val(op::U_DIV, uint, &[x, y]);
    let r = c.b.val(op::U_MOD, uint, &[x, y]);
    let po = elem(&mut c, o, i, false);
    c.b.code(op::STORE, &[po, q]);
    let j = c.b.val(op::I_ADD, uint, &[i, k64]);
    let pr = elem(&mut c, o, j, false);
    c.b.code(op::STORE, &[pr, r]);
    end(c)
}
