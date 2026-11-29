// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! SPIR-V compute shaders to Ampere instructions.
//!
//! Stage V1 (this file): one entry point, straight-line code plus `if` blocks (run as
//! predicated code, and `if (...) return;` as an early `EXIT`), 32-bit integer and
//! float arithmetic, storage buffers, push constants and the compute built-ins.
//! Loops (BSSY/BSYNC reconvergence), shared memory, barriers, subgroups and 16-bit
//! types are later stages in `docs/SATIN_VULKAN_COMPUTE_PLAN_2026_11_29.md`.

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use crate::abi;
use crate::sm86::{self, Cmp, Ctl, Instr, Mem, Mufu, OpR, SrcR};
use crate::spirv::{builtin, deco, op, storage, Error, Module, EXEC_MODEL_GL_COMPUTE, EXEC_MODE_LOCAL_SIZE, GLSL_COS, GLSL_FMA, GLSL_SIN, GLSL_UNPACK_HALF_2X16};

/// A virtual register: a value and which 32-bit word of it.
pub type VReg = (u32, u8);
const VRZ: VReg = (u32::MAX, 0);

#[derive(Clone, Debug)]
enum Ty {
    Void,
    Bool,
    Int { signed: bool, width: u32 },
    Float { width: u32 },
    Vector { n: u32 },
    Array { elem: u32 },
    Struct { members: Vec<u32> },
    Ptr { pointee: u32 },
    Other,
}

#[derive(Clone, Copy, Debug)]
enum Val {
    R(VReg),
    K(u32),
    /// A word of the root constant buffer (c[0x0][off]).
    Cb(u16),
    P(u8),
    /// A storage-buffer element: binding, element index, element size, byte offset.
    BufPtr { binding: u32, index: Opnd, stride: u32, offset: u32 },
    PushPtr { offset: u32 },
    BuiltinPtr { kind: u32 },
    BuiltinCompPtr { kind: u32, comp: u32 },
    BuiltinVec { kind: u32 },
    /// A function-local variable (or one component of it; `ALL` for the whole).
    VarPtr { var: u32, comp: u32 },
    /// A vector of up to four 32-bit values.
    Vec { n: u8, r: [VReg; 4] },
}

const ALL: u32 = u32::MAX;

/// SPIR-V conditions get P0..P3; P4..P6 belong to sequences the compiler expands
/// (division), which never outlive the instruction they implement.
const USER_PREDS: u8 = 4;
const P_DIV: u8 = 6;
const P_DIV_BIG: u8 = 5;
const P_DIV_FIX: u8 = 4;
/// 1 / (2 pi): MUFU.SIN and MUFU.COS take revolutions.
const INV_2PI: u32 = 0x3e22_f983;

type Body = Vec<(u16, Vec<u32>)>;
type Funcs = BTreeMap<u32, (Vec<u32>, Body)>;

#[derive(Clone, Copy, Debug)]
enum Opnd {
    R(VReg),
    K(u32),
}

/// The compiled program and what the driver must set up to launch it.
pub struct Kernel {
    pub code: Vec<Instr>,
    pub bytes: Vec<u8>,
    /// Registers per thread for the QMD.
    pub regs: u32,
    pub local_size: [u32; 3],
    /// Storage-buffer bindings in descriptor set 0 the root table must fill.
    pub bindings: Vec<u32>,
    /// Bytes of push constants read.
    pub push_bytes: u32,
}

struct VInstr {
    pred: Option<(u8, bool)>,
    op: OpR<VReg>,
}

#[derive(Default)]
struct Decos {
    binding: Option<u32>,
    set: Option<u32>,
    builtin: Option<u32>,
    stride: Option<u32>,
}

struct Lower {
    tys: BTreeMap<u32, Ty>,
    consts: BTreeMap<u32, u32>,
    decos: BTreeMap<u32, Decos>,
    member_offsets: BTreeMap<(u32, u32), u32>,
    vars: BTreeMap<u32, (u32, u32)>, // id -> (pointee type, storage class)
    vals: BTreeMap<u32, Val>,
    glsl: Option<u32>,
    local: [u32; 3],
    code: Vec<VInstr>,
    next_val: u32,
    widths: Vec<u8>,
    next_pred: u8,
    pred: Option<(u8, bool)>,
    label_pred: BTreeMap<u32, Option<(u8, bool)>>,
    pending_merge: Option<u32>,
    bases: BTreeMap<u32, VReg>,
    builtin_cache: BTreeMap<(u32, u32), VReg>,
    push_bytes: u32,
    /// Registers of function-local variables, one per component.
    fvars: BTreeMap<u32, Vec<VReg>>,
    depth: u32,
}

impl Lower {
    fn val(&mut self, width: u8) -> u32 {
        let v = self.next_val;
        self.next_val += 1;
        self.widths.push(width);
        v
    }
    fn emit(&mut self, op: OpR<VReg>) {
        self.code.push(VInstr { pred: self.pred, op });
    }
    fn emit_unpredicated(&mut self, op: OpR<VReg>) {
        self.code.push(VInstr { pred: None, op });
    }
    /// Under one of the compiler's own predicates (`P_DIV..`), whatever the current `if`.
    fn emit_pred(&mut self, p: u8, op: OpR<VReg>) {
        self.code.push(VInstr { pred: Some((p, false)), op });
    }
    fn get(&self, id: u32) -> Result<Val, Error> {
        if let Some(k) = self.consts.get(&id) {
            return Ok(Val::K(*k));
        }
        self.vals.get(&id).copied().ok_or(Error::BadId(id))
    }
    fn reg(&mut self, v: Val) -> Result<VReg, Error> {
        match v {
            Val::R(r) => Ok(r),
            Val::K(0) => Ok(VRZ),
            Val::K(k) => {
                let d = (self.val(1), 0);
                self.emit(OpR::Mov { d, s: SrcR::Imm(k) });
                Ok(d)
            }
            Val::Cb(off) => {
                let d = (self.val(1), 0);
                self.emit(OpR::Mov { d, s: SrcR::Cbuf { idx: 0, off } });
                Ok(d)
            }
            _ => Err(Error::Shape("value is not a 32-bit scalar")),
        }
    }
    fn src(&mut self, v: Val) -> Result<SrcR<VReg>, Error> {
        match v {
            Val::R(r) => Ok(SrcR::Reg(r)),
            Val::K(k) => Ok(SrcR::Imm(k)),
            Val::Cb(off) => Ok(SrcR::Cbuf { idx: 0, off }),
            _ => Err(Error::Shape("value is not a 32-bit scalar")),
        }
    }
    /// For commutative ops: keep a register in operand A when there is one.
    fn ab(&mut self, x: Val, y: Val) -> Result<(VReg, SrcR<VReg>), Error> {
        let (x, y) = if !matches!(x, Val::R(_)) && matches!(y, Val::R(_)) { (y, x) } else { (x, y) };
        Ok((self.reg(x)?, self.src(y)?))
    }
    fn new_pred(&mut self) -> Result<u8, Error> {
        if self.next_pred >= USER_PREDS {
            return Err(Error::Shape("more than 4 conditions (predicate reuse is stage V2)"));
        }
        let p = self.next_pred;
        self.next_pred += 1;
        Ok(p)
    }
    fn is_float(&self, ty: u32) -> bool {
        matches!(self.tys.get(&ty), Some(Ty::Float { .. }))
    }
    fn is_signed(&self, ty: u32) -> bool {
        matches!(self.tys.get(&ty), Some(Ty::Int { signed: true, .. }))
    }
    fn scalar32(&self, ty: u32) -> Result<(), Error> {
        match self.tys.get(&ty) {
            Some(Ty::Int { width: 32, .. }) | Some(Ty::Float { width: 32 }) => Ok(()),
            _ => Err(Error::Shape("only 32-bit scalars in buffers (stage V1)")),
        }
    }

    fn load_var(&mut self, var: u32, comp: u32) -> Result<Val, Error> {
        let regs = self.fvars.get(&var).cloned().ok_or(Error::BadId(var))?;
        // A load is a value: copy, so later stores to the variable do not change it.
        let mut out = [VRZ; 4];
        let pick: Vec<usize> = if comp == ALL { (0..regs.len()).collect() } else { alloc::vec![comp as usize] };
        for (k, &c) in pick.iter().enumerate() {
            let src = *regs.get(c).ok_or(Error::Shape("component"))?;
            let d = (self.val(1), 0);
            self.emit(OpR::Mov { d, s: SrcR::Reg(src) });
            out[k] = d;
        }
        Ok(if pick.len() == 1 { Val::R(out[0]) } else { Val::Vec { n: pick.len() as u8, r: out } })
    }

    /// Stores run under the current predicate: lanes outside an `if` keep the old value.
    fn store_var(&mut self, var: u32, comp: u32, v: Val) -> Result<(), Error> {
        let regs = self.fvars.get(&var).cloned().ok_or(Error::BadId(var))?;
        match (comp, v) {
            (ALL, Val::Vec { n, r }) => {
                if n as usize != regs.len() {
                    return Err(Error::Shape("vector store size"));
                }
                for k in 0..n as usize {
                    self.emit(OpR::Mov { d: regs[k], s: SrcR::Reg(r[k]) });
                }
            }
            (c, v) => {
                let c = if c == ALL { 0 } else { c as usize };
                let d = *regs.get(c).ok_or(Error::Shape("component"))?;
                let s = self.src(v)?;
                self.emit(OpR::Mov { d, s });
            }
        }
        Ok(())
    }

    /// IEEE half (low or high 16 bits of `x`) to f32 without a conversion unit: the
    /// magnitude bits shifted into place and scaled by 2^112 (exact for normals, zero and
    /// subnormals), then the sign. Half infinities and NaNs are not special-cased (V3
    /// replaces this with `F2F.F32.F16`).
    fn half_to_f32(&mut self, x: VReg, high: bool) -> VReg {
        let h = if high {
            let t = (self.val(1), 0);
            self.emit(OpR::Shf { d: t, a: x, s: SrcR::Imm(16), right: true, signed: false });
            t
        } else {
            x
        };
        let mag = (self.val(1), 0);
        self.emit(OpR::Lop3 { d: mag, a: h, b: SrcR::Imm(0x7fff), c: VRZ, lut: 0xc0 });
        let sh = (self.val(1), 0);
        self.emit(OpR::Shf { d: sh, a: mag, s: SrcR::Imm(13), right: false, signed: false });
        let f = (self.val(1), 0);
        self.emit(OpR::Fmul { d: f, a: sh, b: SrcR::Imm(0x7780_0000) });
        let sign = (self.val(1), 0);
        self.emit(OpR::Lop3 { d: sign, a: h, b: SrcR::Imm(0x8000), c: VRZ, lut: 0xc0 });
        let sign32 = (self.val(1), 0);
        self.emit(OpR::Shf { d: sign32, a: sign, s: SrcR::Imm(16), right: false, signed: false });
        let out = (self.val(1), 0);
        self.emit(OpR::Lop3 { d: out, a: f, b: SrcR::Reg(sign32), c: VRZ, lut: 0xfc });
        out
    }

    /// u32 to f32, correctly rounded, without a conversion unit: each 16-bit half becomes
    /// exact through the 2^23 magic number, and one FFMA (hi * 65536 + lo) rounds once.
    fn u32_to_f32(&mut self, v: Val) -> Result<Val, Error> {
        if let Val::K(k) = v {
            return Ok(Val::K((k as f32).to_bits()));
        }
        let x = self.reg(v)?;
        let hi = (self.val(1), 0);
        self.emit(OpR::Shf { d: hi, a: x, s: SrcR::Imm(16), right: true, signed: false });
        let lo = (self.val(1), 0);
        self.emit(OpR::Lop3 { d: lo, a: x, b: SrcR::Imm(0xffff), c: VRZ, lut: 0xc0 });
        let exact = |l: &mut Lower, r: VReg| {
            let m = (l.val(1), 0);
            l.emit(OpR::Lop3 { d: m, a: r, b: SrcR::Imm(0x4b00_0000), c: VRZ, lut: 0xfc });
            let f = (l.val(1), 0);
            l.emit(OpR::Fadd { d: f, a: m, b: SrcR::Imm(0xcb00_0000), neg_b: false });
            f
        };
        let fh = exact(self, hi);
        let fl = exact(self, lo);
        let d = (self.val(1), 0);
        self.emit(OpR::Ffma { d, a: fh, b: SrcR::Imm(0x4780_0000), c: fl });
        Ok(Val::R(d))
    }

    fn builtin_comp(&mut self, kind: u32, comp: u32) -> Result<Val, Error> {
        if comp > 2 {
            return Err(Error::Shape("built-in component"));
        }
        if let Some(r) = self.builtin_cache.get(&(kind, comp)) {
            return Ok(Val::R(*r));
        }
        let v = match kind {
            builtin::LOCAL_INVOCATION_ID | builtin::WORKGROUP_ID => {
                let sr = if kind == builtin::LOCAL_INVOCATION_ID { sm86::SR_TID_X } else { sm86::SR_CTAID_X };
                let d = (self.val(1), 0);
                self.emit(OpR::S2r { d, sr: sr + comp as u8 });
                d
            }
            builtin::GLOBAL_INVOCATION_ID => {
                let t = (self.val(1), 0);
                self.emit(OpR::S2r { d: t, sr: sm86::SR_TID_X + comp as u8 });
                let g = (self.val(1), 0);
                self.emit(OpR::S2r { d: g, sr: sm86::SR_CTAID_X + comp as u8 });
                let d = (self.val(1), 0);
                self.emit(OpR::Imad { d, a: g, b: SrcR::Imm(self.local[comp as usize]), c: t, signed: true });
                d
            }
            builtin::NUM_WORKGROUPS => return Ok(Val::Cb(abi::NUM_GROUPS + 4 * comp as u16)),
            _ => return Err(Error::Shape("unsupported built-in")),
        };
        if self.pred.is_none() {
            self.builtin_cache.insert((kind, comp), v);
        }
        Ok(Val::R(v))
    }

    /// The 64-bit address of a storage-buffer element.
    fn address(&mut self, binding: u32, index: Opnd, stride: u32, offset: u32) -> Result<(VReg, i32), Error> {
        let base = *self.bases.get(&binding).ok_or(Error::Shape("buffer base"))?;
        // LDG/STG carry a signed 24-bit displacement; larger member offsets are refused
        // rather than silently truncated (folding them into the address is stage V2).
        if offset >= 1 << 23 {
            return Err(Error::Shape("buffer member offset of 8 MiB or more (stage V2)"));
        }
        match index {
            Opnd::K(k) => {
                let off = (k as u64) * stride as u64 + offset as u64;
                if off < (1 << 23) {
                    return Ok((base, off as i32));
                }
                let v = self.val(2);
                let r = (self.val(1), 0);
                self.emit(OpR::Mov { d: r, s: SrcR::Imm(k) });
                self.emit(OpR::ImadWide { d: (v, 0), a: r, b: SrcR::Imm(stride), c: base, signed: false });
                Ok(((v, 0), offset as i32))
            }
            Opnd::R(r) => {
                let v = self.val(2);
                self.emit(OpR::ImadWide { d: (v, 0), a: r, b: SrcR::Imm(stride), c: base, signed: false });
                Ok(((v, 0), offset as i32))
            }
        }
    }
}

fn binop_int(l: &mut Lower, opc: u16, ty: u32, x: Val, y: Val) -> Result<Val, Error> {
    let d = (l.val(1), 0);
    match opc {
        op::I_ADD => {
            let (a, b) = l.ab(x, y)?;
            l.emit(OpR::Iadd3 { d, a, b, c: VRZ, neg_b: false });
        }
        op::I_SUB => {
            let a = l.reg(x)?;
            match y {
                Val::K(k) => l.emit(OpR::Iadd3 { d, a, b: SrcR::Imm(k.wrapping_neg()), c: VRZ, neg_b: false }),
                _ => {
                    let b = l.src(y)?;
                    l.emit(OpR::Iadd3 { d, a, b, c: VRZ, neg_b: true })
                }
            }
        }
        op::I_MUL => {
            let (a, b) = l.ab(x, y)?;
            l.emit(OpR::Imad { d, a, b, c: VRZ, signed: true });
        }
        op::BITWISE_AND | op::BITWISE_OR | op::BITWISE_XOR => {
            let lut = match opc {
                op::BITWISE_AND => 0xc0,
                op::BITWISE_OR => 0xfc,
                _ => 0x3c,
            };
            let (a, b) = l.ab(x, y)?;
            l.emit(OpR::Lop3 { d, a, b, c: VRZ, lut });
        }
        op::SHIFT_LEFT_LOGICAL | op::SHIFT_RIGHT_LOGICAL | op::SHIFT_RIGHT_ARITHMETIC => {
            let a = l.reg(x)?;
            let s = l.src(y)?;
            l.emit(OpR::Shf {
                d,
                a,
                s,
                right: opc != op::SHIFT_LEFT_LOGICAL,
                signed: opc == op::SHIFT_RIGHT_ARITHMETIC,
            });
        }
        _ => return Err(Error::Unsupported(opc)),
    }
    let _ = ty;
    Ok(Val::R(d))
}

/// Unsigned `n / d` and `n % d`, with no divide unit: 32 restoring steps over the
/// pair (r, q), q starting as n and shifting the quotient in from the right. A divisor
/// of 2^31 or more would overflow `2r + bit`, so that case (quotient 0 or 1) is fixed
/// up after the loop. Division by zero gives 0xffffffff, which Vulkan leaves undefined.
fn udiv(l: &mut Lower, x: Val, y: Val, rem: bool) -> Result<Val, Error> {
    if let Val::K(k) = y {
        if k.is_power_of_two() {
            let n = l.reg(x)?;
            let d = (l.val(1), 0);
            if rem {
                l.emit(OpR::Lop3 { d, a: n, b: SrcR::Imm(k - 1), c: VRZ, lut: 0xc0 });
            } else {
                l.emit(OpR::Shf { d, a: n, s: SrcR::Imm(k.trailing_zeros()), right: true, signed: false });
            }
            return Ok(Val::R(d));
        }
    }
    let n = l.reg(x)?;
    let dv = l.reg(y)?;
    let (q, r, t) = ((l.val(1), 0), (l.val(1), 0), (l.val(1), 0));
    l.emit(OpR::Mov { d: q, s: SrcR::Reg(n) });
    l.emit(OpR::Mov { d: r, s: SrcR::Reg(VRZ) });
    for _ in 0..32 {
        l.emit(OpR::Shf { d: t, a: q, s: SrcR::Imm(31), right: true, signed: false });
        l.emit(OpR::Imad { d: r, a: r, b: SrcR::Imm(2), c: t, signed: true });
        l.emit(OpR::Iadd3 { d: q, a: q, b: SrcR::Reg(q), c: VRZ, neg_b: false });
        l.emit(OpR::Isetp { p: P_DIV, a: r, b: SrcR::Reg(dv), cmp: Cmp::Ge, signed: false, acc: sm86::PT });
        l.emit_pred(P_DIV, OpR::Iadd3 { d: r, a: r, b: SrcR::Reg(dv), c: VRZ, neg_b: true });
        l.emit_pred(P_DIV, OpR::Iadd3 { d: q, a: q, b: SrcR::Imm(1), c: VRZ, neg_b: false });
    }
    l.emit(OpR::Isetp { p: P_DIV_BIG, a: dv, b: SrcR::Imm(0x8000_0000), cmp: Cmp::Ge, signed: false, acc: sm86::PT });
    l.emit(OpR::Isetp { p: P_DIV_FIX, a: n, b: SrcR::Reg(dv), cmp: Cmp::Ge, signed: false, acc: P_DIV_BIG });
    l.emit_pred(P_DIV_BIG, OpR::Mov { d: q, s: SrcR::Reg(VRZ) });
    l.emit_pred(P_DIV_FIX, OpR::Mov { d: q, s: SrcR::Imm(1) });
    if !rem {
        return Ok(Val::R(q));
    }
    // n - q * d.
    let nd = (l.val(1), 0);
    l.emit(OpR::Iadd3 { d: nd, a: VRZ, b: SrcR::Reg(dv), c: VRZ, neg_b: true });
    let m = (l.val(1), 0);
    l.emit(OpR::Imad { d: m, a: q, b: SrcR::Reg(nd), c: n, signed: true });
    Ok(Val::R(m))
}

fn binop_float(l: &mut Lower, opc: u16, x: Val, y: Val) -> Result<Val, Error> {
    let d = (l.val(1), 0);
    match opc {
        op::F_ADD => {
            let (a, b) = l.ab(x, y)?;
            l.emit(OpR::Fadd { d, a, b, neg_b: false });
        }
        op::F_SUB => {
            let a = l.reg(x)?;
            match y {
                Val::K(k) => l.emit(OpR::Fadd { d, a, b: SrcR::Imm(k ^ 0x8000_0000), neg_b: false }),
                _ => {
                    let b = l.src(y)?;
                    l.emit(OpR::Fadd { d, a, b, neg_b: true })
                }
            }
        }
        op::F_MUL => {
            let (a, b) = l.ab(x, y)?;
            l.emit(OpR::Fmul { d, a, b });
        }
        _ => return Err(Error::Unsupported(opc)),
    }
    Ok(Val::R(d))
}

fn compare(l: &mut Lower, opc: u16, x: Val, y: Val) -> Result<Val, Error> {
    let (cmp, signed, float) = match opc {
        op::I_EQUAL => (Cmp::Eq, false, false),
        op::I_NOT_EQUAL => (Cmp::Ne, false, false),
        op::U_LESS_THAN => (Cmp::Lt, false, false),
        op::S_LESS_THAN => (Cmp::Lt, true, false),
        op::U_LESS_THAN_EQUAL => (Cmp::Le, false, false),
        op::S_LESS_THAN_EQUAL => (Cmp::Le, true, false),
        op::U_GREATER_THAN => (Cmp::Gt, false, false),
        op::S_GREATER_THAN => (Cmp::Gt, true, false),
        op::U_GREATER_THAN_EQUAL => (Cmp::Ge, false, false),
        op::S_GREATER_THAN_EQUAL => (Cmp::Ge, true, false),
        op::F_ORD_LESS_THAN => (Cmp::Lt, false, true),
        op::F_ORD_GREATER_THAN => (Cmp::Gt, false, true),
        _ => return Err(Error::Unsupported(opc)),
    };
    let p = l.new_pred()?;
    let a = l.reg(x)?;
    let b = l.src(y)?;
    if float {
        l.emit(OpR::Fsetp { p, a, b, cmp });
    } else {
        l.emit(OpR::Isetp { p, a, b, cmp, signed, acc: sm86::PT });
    }
    Ok(Val::P(p))
}

pub fn compile(words: &[u32]) -> Result<Kernel, Error> {
    let m = Module::parse(words)?;
    let mut l = Lower {
        tys: BTreeMap::new(),
        consts: BTreeMap::new(),
        decos: BTreeMap::new(),
        member_offsets: BTreeMap::new(),
        vars: BTreeMap::new(),
        vals: BTreeMap::new(),
        glsl: None,
        local: [1, 1, 1],
        code: Vec::new(),
        next_val: 0,
        widths: Vec::new(),
        next_pred: 0,
        pred: None,
        label_pred: BTreeMap::new(),
        pending_merge: None,
        bases: BTreeMap::new(),
        builtin_cache: BTreeMap::new(),
        push_bytes: 0,
        fvars: BTreeMap::new(),
        depth: 0,
    };
    let mut entry = None;
    let mut in_fn = false;
    let mut funcs: Funcs = BTreeMap::new();
    let mut cur = 0u32;

    // Pass 1: everything outside the function body.
    for i in m.insts() {
        let a = i.args;
        let arg = |n: usize| a.get(n).copied().ok_or(Error::Truncated);
        if in_fn {
            let f = funcs.get_mut(&cur).ok_or(Error::Truncated)?;
            match i.op {
                op::FUNCTION_END => in_fn = false,
                op::FUNCTION_PARAMETER => f.0.push(arg(1)?),
                _ => f.1.push((i.op, a.to_vec())),
            }
            continue;
        }
        match i.op {
            op::ENTRY_POINT => {
                if arg(0)? == EXEC_MODEL_GL_COMPUTE && entry.is_none() {
                    entry = Some(arg(1)?);
                }
            }
            op::EXECUTION_MODE => {
                if arg(1)? == EXEC_MODE_LOCAL_SIZE {
                    l.local = [arg(2)?, arg(3)?, arg(4)?];
                }
            }
            op::EXT_INST_IMPORT => {
                if crate::spirv::string_words("GLSL.std.450").as_slice() == &a[1..] {
                    l.glsl = Some(arg(0)?);
                }
            }
            op::DECORATE => {
                let d = l.decos.entry(arg(0)?).or_default();
                match arg(1)? {
                    deco::BINDING => d.binding = Some(arg(2)?),
                    deco::DESCRIPTOR_SET => d.set = Some(arg(2)?),
                    deco::BUILT_IN => d.builtin = Some(arg(2)?),
                    deco::ARRAY_STRIDE => d.stride = Some(arg(2)?),
                    _ => {}
                }
            }
            op::MEMBER_DECORATE => {
                if arg(2)? == deco::OFFSET {
                    l.member_offsets.insert((arg(0)?, arg(1)?), arg(3)?);
                }
            }
            op::TYPE_VOID => {
                l.tys.insert(arg(0)?, Ty::Void);
            }
            op::TYPE_BOOL => {
                l.tys.insert(arg(0)?, Ty::Bool);
            }
            op::TYPE_INT => {
                l.tys.insert(arg(0)?, Ty::Int { width: arg(1)?, signed: arg(2)? != 0 });
            }
            op::TYPE_FLOAT => {
                l.tys.insert(arg(0)?, Ty::Float { width: arg(1)? });
            }
            op::TYPE_VECTOR => {
                l.tys.insert(arg(0)?, Ty::Vector { n: arg(2)? });
            }
            op::TYPE_ARRAY | op::TYPE_RUNTIME_ARRAY => {
                l.tys.insert(arg(0)?, Ty::Array { elem: arg(1)? });
            }
            op::TYPE_STRUCT => {
                l.tys.insert(arg(0)?, Ty::Struct { members: a[1..].to_vec() });
            }
            op::TYPE_POINTER => {
                l.tys.insert(arg(0)?, Ty::Ptr { pointee: arg(2)? });
            }
            op::TYPE_FUNCTION => {
                l.tys.insert(arg(0)?, Ty::Other);
            }
            op::CONSTANT => {
                l.consts.insert(arg(1)?, arg(2)?);
            }
            op::CONSTANT_TRUE | op::CONSTANT_FALSE => {
                return Err(Error::Unsupported(i.op));
            }
            op::VARIABLE => {
                let ty = arg(0)?;
                let id = arg(1)?;
                let class = arg(2)?;
                let pointee = match l.tys.get(&ty) {
                    Some(Ty::Ptr { pointee, .. }) => *pointee,
                    _ => return Err(Error::Shape("variable type")),
                };
                l.vars.insert(id, (pointee, class));
            }
            op::FUNCTION => {
                cur = arg(1)?;
                funcs.insert(cur, (Vec::new(), Vec::new()));
                in_fn = true;
            }
            _ => {}
        }
    }
    if entry.is_none() {
        return Err(Error::NoComputeEntry);
    }

    // Variables become pointer values; buffer base addresses load once up front.
    let mut bindings = Vec::new();
    let vars: Vec<(u32, (u32, u32))> = l.vars.iter().map(|(k, v)| (*k, *v)).collect();
    for (id, (pointee, class)) in vars {
        let d = l.decos.get(&id);
        match class {
            storage::STORAGE_BUFFER | storage::UNIFORM => {
                let binding = d.and_then(|d| d.binding).ok_or(Error::Shape("buffer without binding"))?;
                if d.and_then(|d| d.set).unwrap_or(0) != 0 {
                    return Err(Error::Shape("only descriptor set 0 (stage V1)"));
                }
                if binding >= abi::MAX_BINDINGS {
                    return Err(Error::Shape("binding above 31"));
                }
                let v = l.val(2);
                let off = abi::BUFFERS + 8 * binding as u16;
                l.emit_unpredicated(OpR::Mov { d: (v, 0), s: SrcR::Cbuf { idx: 0, off } });
                l.emit_unpredicated(OpR::Mov { d: (v, 1), s: SrcR::Cbuf { idx: 0, off: off + 4 } });
                l.bases.insert(binding, (v, 0));
                bindings.push(binding);
                l.vals.insert(id, Val::BufPtr { binding, index: Opnd::K(0), stride: 0, offset: 0 });
                let _ = pointee;
            }
            storage::PUSH_CONSTANT => {
                l.vals.insert(id, Val::PushPtr { offset: 0 });
            }
            storage::INPUT => {
                let kind = d.and_then(|d| d.builtin).ok_or(Error::Shape("input without BuiltIn"))?;
                l.vals.insert(id, Val::BuiltinPtr { kind });
            }
            _ => return Err(Error::Shape("unsupported variable storage class")),
        }
    }

    // Pass 2: the entry function's body, with calls inlined.
    let (_, body) = funcs.get(&entry.unwrap_or(0)).ok_or(Error::NoComputeEntry)?;
    run_body(&mut l, &funcs, body, false)?;
    l.code.push(VInstr { pred: None, op: OpR::Exit });

    let (code, regs) = allocate(&l.code, &l.widths)?;
    let code = schedule(code);
    let bytes = sm86::assemble(&code);
    bindings.sort_unstable();
    Ok(Kernel { code, bytes, regs, local_size: l.local, bindings, push_bytes: l.push_bytes })
}

/// Lowers one function body. `callee` bodies are inlined at their call: a single block,
/// run under the caller's predicate, ending in `OpReturn` or `OpReturnValue`.
fn run_body(l: &mut Lower, funcs: &Funcs, body: &[(u16, Vec<u32>)], callee: bool) -> Result<Option<Val>, Error> {
    let mut first_label = true;
    for (opc, a) in body {
        let opc = *opc;
        let arg = |n: usize| a.get(n).copied().ok_or(Error::Truncated);
        match opc {
            op::LABEL => {
                let id = arg(0)?;
                if first_label {
                    first_label = false;
                    if !callee {
                        l.pred = None;
                    }
                } else if callee {
                    return Err(Error::Shape("called function with branches (stage V2)"));
                } else {
                    l.pred = *l.label_pred.get(&id).ok_or(Error::Shape("unstructured or loop block (stage V2)"))?;
                }
            }
            op::SELECTION_MERGE => {
                if l.pred.is_some() {
                    return Err(Error::Shape("nested if (stage V2)"));
                }
                l.pending_merge = Some(arg(0)?);
            }
            op::BRANCH_CONDITIONAL => {
                let merge = l.pending_merge.take().ok_or(Error::Shape("branch without merge"))?;
                let p = match l.get(arg(0)?)? {
                    Val::P(p) => p,
                    _ => return Err(Error::Shape("condition")),
                };
                let (t, f) = (arg(1)?, arg(2)?);
                if t != merge {
                    l.label_pred.insert(t, Some((p, false)));
                }
                if f != merge {
                    l.label_pred.insert(f, Some((p, true)));
                }
                l.label_pred.insert(merge, None);
            }
            op::BRANCH => {
                let target = arg(0)?;
                if l.label_pred.get(&target) != Some(&None) {
                    return Err(Error::Shape("branch to a non-merge block (stage V2)"));
                }
            }
            op::RETURN if callee => return Ok(None),
            op::RETURN_VALUE => {
                if !callee {
                    return Err(Error::Shape("OpReturnValue in the entry point"));
                }
                return Ok(Some(l.get(arg(0)?)?));
            }
            op::RETURN => {
                if let Some((p, n)) = l.pred {
                    l.code.push(VInstr { pred: Some((p, n)), op: OpR::Exit });
                }
            }
            op::LOAD => {
                let (ty, id, ptr) = (arg(0)?, arg(1)?, arg(2)?);
                let v = match l.get(ptr)? {
                    Val::BufPtr { binding, index, stride, offset } => {
                        l.scalar32(ty)?;
                        let (addr, off) = l.address(binding, index, stride, offset)?;
                        let d = (l.val(1), 0);
                        l.emit(OpR::Ldg { d, addr, off, mem: Mem::B32 });
                        Val::R(d)
                    }
                    Val::PushPtr { offset } => {
                        l.scalar32(ty)?;
                        if offset + 4 > abi::PUSH_MAX {
                            return Err(Error::Shape("push constants above 128 bytes"));
                        }
                        l.push_bytes = l.push_bytes.max(offset + 4);
                        Val::Cb(abi::PUSH + offset as u16)
                    }
                    Val::BuiltinPtr { kind } => Val::BuiltinVec { kind },
                    Val::BuiltinCompPtr { kind, comp } => l.builtin_comp(kind, comp)?,
                    Val::VarPtr { var, comp } => l.load_var(var, comp)?,
                    _ => return Err(Error::Shape("load")),
                };
                l.vals.insert(id, v);
            }
            op::STORE => {
                let (ptr, obj) = (arg(0)?, arg(1)?);
                match l.get(ptr)? {
                    Val::BufPtr { binding, index, stride, offset } => {
                        let v = l.get(obj)?;
                        let data = l.reg(v)?;
                        let (addr, off) = l.address(binding, index, stride, offset)?;
                        l.emit(OpR::Stg { addr, data, off, mem: Mem::B32 });
                    }
                    Val::VarPtr { var, comp } => {
                        let v = l.get(obj)?;
                        l.store_var(var, comp, v)?;
                    }
                    _ => return Err(Error::Shape("store target")),
                }
            }
            op::ACCESS_CHAIN | op::IN_BOUNDS_ACCESS_CHAIN => {
                let (id, base) = (arg(1)?, arg(2)?);
                let idx = &a[3..];
                let v = match l.get(base)? {
                    Val::BufPtr { binding, .. } => {
                        let var_ty = l.vars.get(&base).map(|v| v.0).ok_or(Error::Shape("buffer chain base"))?;
                        let member = *idx.first().and_then(|i| l.consts.get(i)).ok_or(Error::Shape("buffer member"))?;
                        let mty = match l.tys.get(&var_ty) {
                            Some(Ty::Struct { members }) => *members.get(member as usize).ok_or(Error::Shape("member"))?,
                            _ => return Err(Error::Shape("buffer block")),
                        };
                        let offset = l.member_offsets.get(&(var_ty, member)).copied().unwrap_or(0);
                        match (l.tys.get(&mty).cloned(), idx.len()) {
                            (_, 1) => Val::BufPtr { binding, index: Opnd::K(0), stride: 0, offset },
                            (Some(Ty::Array { elem }), 2) => {
                                let stride = l.decos.get(&mty).and_then(|d| d.stride).ok_or(Error::Shape("ArrayStride"))?;
                                l.scalar32(elem)?;
                                let index = match l.get(idx[1])? {
                                    Val::K(k) => Opnd::K(k),
                                    other => Opnd::R(l.reg(other)?),
                                };
                                Val::BufPtr { binding, index, stride, offset }
                            }
                            _ => return Err(Error::Shape("buffer access chain (stage V1: struct { T data[]; })")),
                        }
                    }
                    Val::PushPtr { .. } => {
                        let var_ty = l.vars.get(&base).map(|v| v.0).ok_or(Error::Shape("push chain base"))?;
                        if idx.len() != 1 {
                            return Err(Error::Shape("push constant chain"));
                        }
                        let member = *l.consts.get(&idx[0]).ok_or(Error::Shape("push member"))?;
                        let offset = l.member_offsets.get(&(var_ty, member)).copied().unwrap_or(0);
                        Val::PushPtr { offset }
                    }
                    Val::BuiltinPtr { kind } => {
                        let comp = *idx.first().and_then(|i| l.consts.get(i)).ok_or(Error::Shape("built-in index"))?;
                        Val::BuiltinCompPtr { kind, comp }
                    }
                    Val::VarPtr { var, comp: ALL } if idx.len() == 1 => {
                        let comp = *l.consts.get(&idx[0]).ok_or(Error::Shape("dynamic index into a local vector"))?;
                        Val::VarPtr { var, comp }
                    }
                    _ => return Err(Error::Shape("access chain base")),
                };
                l.vals.insert(id, v);
            }
            op::COMPOSITE_EXTRACT => {
                let (id, comp) = (arg(1)?, arg(2)?);
                let k = arg(3)?;
                let v = match l.get(comp)? {
                    Val::BuiltinVec { kind } => l.builtin_comp(kind, k)?,
                    Val::Vec { n, r } if k < n as u32 => Val::R(r[k as usize]),
                    _ => return Err(Error::Shape("composite extract (stage V1: built-ins only)")),
                };
                l.vals.insert(id, v);
            }
            op::BITCAST => {
                let v = l.get(arg(2)?)?;
                l.vals.insert(arg(1)?, v);
            }
            op::U_DIV | op::U_MOD => {
                let (x, y) = (l.get(arg(2)?)?, l.get(arg(3)?)?);
                let v = udiv(l, x, y, opc == op::U_MOD)?;
                l.vals.insert(arg(1)?, v);
            }
            op::I_ADD | op::I_SUB | op::I_MUL | op::BITWISE_AND | op::BITWISE_OR | op::BITWISE_XOR
            | op::SHIFT_LEFT_LOGICAL | op::SHIFT_RIGHT_LOGICAL | op::SHIFT_RIGHT_ARITHMETIC => {
                let ty = arg(0)?;
                let (x, y) = (l.get(arg(2)?)?, l.get(arg(3)?)?);
                let v = binop_int(l, opc, ty, x, y)?;
                let _ = l.is_signed(ty);
                l.vals.insert(arg(1)?, v);
            }
            op::F_ADD | op::F_SUB | op::F_MUL => {
                if !l.is_float(arg(0)?) {
                    return Err(Error::Shape("float op type"));
                }
                let (x, y) = (l.get(arg(2)?)?, l.get(arg(3)?)?);
                let v = binop_float(l, opc, x, y)?;
                l.vals.insert(arg(1)?, v);
            }
            op::I_EQUAL | op::I_NOT_EQUAL | op::U_LESS_THAN | op::S_LESS_THAN | op::U_LESS_THAN_EQUAL
            | op::S_LESS_THAN_EQUAL | op::U_GREATER_THAN | op::S_GREATER_THAN | op::U_GREATER_THAN_EQUAL
            | op::S_GREATER_THAN_EQUAL | op::F_ORD_LESS_THAN | op::F_ORD_GREATER_THAN => {
                let (x, y) = (l.get(arg(2)?)?, l.get(arg(3)?)?);
                let v = compare(l, opc, x, y)?;
                l.vals.insert(arg(1)?, v);
            }
            op::EXT_INST if l.glsl == Some(arg(2)?) && arg(3)? == GLSL_UNPACK_HALF_2X16 => {
                let v = l.get(arg(4)?)?;
                let x = l.reg(v)?;
                let lo = l.half_to_f32(x, false);
                let hi = l.half_to_f32(x, true);
                l.vals.insert(arg(1)?, Val::Vec { n: 2, r: [lo, hi, VRZ, VRZ] });
            }
            op::EXT_INST if l.glsl == Some(arg(2)?) && matches!(arg(3)?, GLSL_SIN | GLSL_COS) => {
                let v = l.get(arg(4)?)?;
                let x = l.reg(v)?;
                let rev = (l.val(1), 0);
                l.emit(OpR::Fmul { d: rev, a: x, b: SrcR::Imm(INV_2PI) });
                let d = (l.val(1), 0);
                let f = if arg(3)? == GLSL_SIN { Mufu::Sin } else { Mufu::Cos };
                l.emit(OpR::Mufu { d, s: rev, f });
                l.vals.insert(arg(1)?, Val::R(d));
            }
            op::EXT_INST => {
                if Some(arg(2)?) != l.glsl || arg(3)? != GLSL_FMA {
                    return Err(Error::Unsupported(opc));
                }
                let (x, y, z) = (l.get(arg(4)?)?, l.get(arg(5)?)?, l.get(arg(6)?)?);
                let (a, b) = l.ab(x, y)?;
                let c = l.reg(z)?;
                let d = (l.val(1), 0);
                l.emit(OpR::Ffma { d, a, b, c });
                l.vals.insert(arg(1)?, Val::R(d));
            }
            op::VARIABLE => {
                let (ty, id) = (arg(0)?, arg(1)?);
                if arg(2)? != storage::FUNCTION || a.len() > 3 {
                    return Err(Error::Shape("local variable"));
                }
                let pointee = match l.tys.get(&ty) {
                    Some(Ty::Ptr { pointee }) => *pointee,
                    _ => return Err(Error::Shape("variable type")),
                };
                let n = match l.tys.get(&pointee) {
                    Some(Ty::Vector { n }) => *n,
                    Some(Ty::Int { width: 32, .. }) | Some(Ty::Float { width: 32 }) => 1,
                    _ => return Err(Error::Shape("local variable of this type (stage V2)")),
                };
                if !(1..=4).contains(&n) {
                    return Err(Error::Shape("vector size"));
                }
                // Inlined callees reuse ids: a second call gets fresh registers.
                let regs: Vec<VReg> = (0..n).map(|_| (l.val(1), 0)).collect();
                l.fvars.insert(id, regs);
                l.vals.insert(id, Val::VarPtr { var: id, comp: ALL });
            }
            op::FUNCTION_CALL => {
                let (id, f) = (arg(1)?, arg(2)?);
                let (params, callee_body) = funcs.get(&f).ok_or(Error::BadId(f))?;
                if params.len() != a.len() - 3 {
                    return Err(Error::Shape("call arguments"));
                }
                if l.depth >= 8 {
                    return Err(Error::Shape("calls nested too deep (recursion?)"));
                }
                for (p, arg_id) in params.iter().zip(&a[3..]) {
                    let v = l.get(*arg_id)?;
                    l.vals.insert(*p, v);
                }
                l.depth += 1;
                let r = run_body(l, funcs, callee_body, true)?;
                l.depth -= 1;
                if let Some(v) = r {
                    l.vals.insert(id, v);
                }
            }
            op::CONVERT_U_TO_F => {
                let v = l.get(arg(2)?)?;
                let r = l.u32_to_f32(v)?;
                l.vals.insert(arg(1)?, r);
            }
            // Debug information.
            op::SOURCE | op::SOURCE_EXTENSION | op::NAME | op::MEMBER_NAME | op::LINE | op::NO_LINE => {}
            other => return Err(Error::Unsupported(other)),
        }
    }
    Ok(None)
}


/// Linear-scan register allocation over the (branch-free) program. Multi-word values
/// get an aligned run of registers.
fn allocate(code: &[VInstr], widths: &[u8]) -> Result<(Vec<Instr>, u32), Error> {
    const LIMIT: usize = 253;
    let n = widths.len();
    let mut last = alloc::vec![0usize; n];
    for (i, vi) in code.iter().enumerate() {
        // Defs count too: a local variable is written again after its last read.
        vi.op.regs(&mut |r: VReg, _def, _w| {
            if r != VRZ {
                last[r.0 as usize] = i;
            }
        });
    }
    let mut phys: Vec<Option<u8>> = alloc::vec![None; n];
    let mut busy = [false; LIMIT];
    let mut owner: Vec<Option<u32>> = alloc::vec![None; LIMIT];
    let mut high = 0usize;
    let mut out = Vec::with_capacity(code.len() + 2);
    for (i, vi) in code.iter().enumerate() {
        let mut defs: Vec<u32> = Vec::new();
        vi.op.regs(&mut |r: VReg, def, _w| {
            if def && r != VRZ && phys[r.0 as usize].is_none() && !defs.contains(&r.0) {
                defs.push(r.0);
            }
        });
        // Values last read here (or earlier) give up their registers; the result may reuse them.
        for r in 0..LIMIT {
            if let Some(v) = owner[r] {
                if last[v as usize] <= i && !defs.contains(&v) {
                    busy[r] = false;
                    owner[r] = None;
                }
            }
        }
        for v in defs {
            let w = widths[v as usize] as usize;
            let align = if w >= 2 { w.min(4) } else { 1 };
            let mut found = None;
            let mut r = 0;
            while r + w <= LIMIT {
                if (r..r + w).all(|x| !busy[x]) {
                    found = Some(r);
                    break;
                }
                r += align;
            }
            let r = found.ok_or(Error::Shape("out of registers (no spilling in stage V1)"))?;
            for x in r..r + w {
                busy[x] = true;
                owner[x] = Some(v);
            }
            phys[v as usize] = Some(r as u8);
            high = high.max(r + w);
        }
        let mut undefined = false;
        let op = vi.op.map(|r: VReg| {
            if r == VRZ {
                sm86::RZ
            } else {
                match phys[r.0 as usize] {
                    Some(p) => p + r.1,
                    None => {
                        undefined = true;
                        sm86::RZ
                    }
                }
            }
        });
        if undefined {
            return Err(Error::Shape("value read before it is written"));
        }
        let mut ins = Instr::new(op);
        if let Some((p, not)) = vi.pred {
            ins.pred = p;
            ins.pred_not = not;
        }
        out.push(ins);
    }
    // Ampere allocates registers per thread in steps of 8; R0..R(high-1) are used.
    let regs = ((high as u32).max(1) + 7) & !7;
    Ok((out, regs.max(16)))
}

/// Conservative scheduling: fixed-latency ops stall long enough for any consumer;
/// variable-latency ops (S2R, memory) post scoreboards that the next instruction waits on.
/// A latency-table scheduler replaces this in stage V3.
fn schedule(mut code: Vec<Instr>) -> Vec<Instr> {
    let mut wait = 0u8;
    for i in code.iter_mut() {
        // nvdisasm rejects stall 15 with the yield bit set (0x1f); CUDA issues long stalls with it clear.
        let mut c = Ctl { yield_: false, ..Ctl::fixed(15) };
        c.wait = wait;
        wait = 0;
        if i.op.variable_latency() {
            c.stall = 2;
            if i.op.writes_reg() {
                c.wr = 0;
                wait |= 1;
            }
            c.rd = 1;
            wait |= 2;
        }
        i.ctl = c;
    }
    // CUDA's tail: a branch to itself, then NOPs to a 128-byte boundary.
    // Stall 0 with the yield bit set is not a valid encoding (nvdisasm rejects it);
    // CUDA's padding uses stall 0, yield clear.
    let pad = Ctl { yield_: false, ..Ctl::fixed(0) };
    let mut tail = Instr::new(OpR::Bra { rel: -16 });
    tail.ctl = pad;
    code.push(tail);
    while code.len() % 8 != 0 {
        let mut nop = Instr::new(OpR::Nop);
        nop.ctl = pad;
        code.push(nop);
    }
    code
}

#[allow(dead_code)]
fn unused(_: &Ty) {
    let _ = (Ty::Void, Ty::Bool, Ty::Other);
}
