// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! SPIR-V compute shaders to Ampere instructions.
//!
//! One entry point (calls inlined). `if` blocks run as predicated code (`if (...)
//! return;` as an early `EXIT`); structured loops are real branches, each wrapped in a
//! BSSY/BSYNC convergence barrier so the warp reconverges before barriers and shuffles.
//! 32-bit integer and float arithmetic, storage buffers, push constants, shared memory,
//! `barrier()`, `subgroupAdd` and the compute built-ins. Loops of 8 trips or fewer
//! with a constant count are unrolled; then CSE, copy propagation, FMA and IADD3
//! fusion, dead-code removal and loop-invariant hoisting run on virtual registers
//! before scheduling and allocation. Nested `if`, break/continue,
//! phis, atomics and 16-bit types are later stages in
//! `docs/SATIN_VULKAN_COMPUTE_PLAN_2026_11_29.md`.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::vec::Vec;

use crate::abi;
use crate::sched;
use crate::sm86::{self, Cmp, Ctl, Instr, Mem, Mufu, OpR, SrcR};
use crate::spirv::{builtin, deco, op, storage, Error, Module, EXEC_MODEL_GL_COMPUTE, EXEC_MODE_LOCAL_SIZE, GLSL_COS, GLSL_EXP, GLSL_FMA, GLSL_FMAX, GLSL_INVERSE_SQRT, GLSL_SIN, GLSL_UNPACK_HALF_2X16};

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
    /// A shared-memory array, or one 32-bit element of it (byte offset + index * 4).
    SharedArr { var: u32 },
    SharedPtr { base: u32, index: Opnd },
    /// A vector of up to four 32-bit values.
    Vec { n: u8, r: [VReg; 4] },
}

const ALL: u32 = u32::MAX;

/// Predicates are virtual until allocation. SPIR-V conditions get ids from 0 and share
/// P0..P3 by live range; the ids below are fixed: P4..P6 belong to sequences the
/// compiler expands (division), which never outlive the instruction they implement.
const VP_USER_MAX: u8 = 252;
const P_DIV: u8 = 254;
const P_DIV_BIG: u8 = 253;
const P_DIV_FIX: u8 = 252;
const VPT: u8 = 255;
const USER_PREDS: u8 = 4;
/// log2(e), for exp(x) = 2^(x log2 e).
const LOG2E: u32 = 0x3fb8_aa3b;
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
    /// Shared memory per workgroup, and named barriers used (0 or 1).
    pub shared_bytes: u32,
    pub barriers: u32,
}

#[derive(Clone, Copy)]
struct VInstr {
    pred: Option<(u8, bool)>,
    op: OpR<VReg>,
    /// For BRA and BSSY: the label whose position becomes the offset.
    target: Option<u32>,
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
    /// Root-table offset of each storage buffer's 64-bit base address.
    bases: BTreeMap<u32, u16>,
    builtin_cache: BTreeMap<(u32, u32), VReg>,
    push_bytes: u32,
    /// Registers of function-local variables, one per component.
    fvars: BTreeMap<u32, Vec<VReg>>,
    depth: u32,
    /// Workgroup (shared) arrays: id -> byte offset; and the bytes used.
    shared: BTreeMap<u32, u32>,
    shared_bytes: u32,
    barriers: u32,
    array_len: BTreeMap<u32, u32>,
    /// Code position of each label, and the loops as (first, last) code positions.
    label_at: BTreeMap<u32, usize>,
    loops: Vec<(usize, usize)>,
    loop_depth: u32,
    /// What local-variable components hold here, and under which predicate: a constant
    /// or the value last stored (straight-line code only, forgotten at every label), so
    /// a load under the same predicate needs no copy.
    known: BTreeMap<(u32, u32), (Val, Option<(u8, bool)>)>,
    /// The shader asked for signed zeros to be kept (SignedZeroInfNanPreserve), so
    /// `x + 0.0` stays an add.
    signed_zeros: bool,
    /// Ids decorated NoContraction (`precise`), and the values they became: no FMA.
    no_contract: BTreeSet<u32>,
    precise: BTreeSet<u32>,
    /// Values made as `r + k` (k a constant), so `buf[i + k]` can share `buf[i]`'s
    /// address and put `k * stride` in the load's displacement.
    sums: BTreeMap<VReg, (VReg, u32)>,
    /// 64-bit element addresses already made in this block, by (binding, index,
    /// stride, predicate).
    addr_cache: BTreeMap<(u32, VReg, u32, Option<(u8, bool)>), u32>,
}

impl Lower {
    fn val(&mut self, width: u8) -> u32 {
        let v = self.next_val;
        self.next_val += 1;
        self.widths.push(width);
        v
    }
    fn emit(&mut self, op: OpR<VReg>) {
        self.code.push(VInstr { pred: self.pred, op, target: None });
    }
    fn emit_unpredicated(&mut self, op: OpR<VReg>) {
        self.code.push(VInstr { pred: None, op, target: None });
    }
    /// Under one of the compiler's own predicates (`P_DIV..`), whatever the current `if`.
    fn emit_pred(&mut self, p: u8, op: OpR<VReg>) {
        self.code.push(VInstr { pred: Some((p, false)), op, target: None });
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
        if self.next_pred >= VP_USER_MAX {
            return Err(Error::Shape("too many conditions"));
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
        if pick.len() == 1 {
            match self.known.get(&(var, pick[0] as u32)) {
                Some(&(v, p)) if p.is_none() || p == self.pred => return Ok(v),
                _ => {}
            }
        }
        for (k, &c) in pick.iter().enumerate() {
            let src = *regs.get(c).ok_or(Error::Shape("component"))?;
            let d = (self.val(1), 0);
            // Unpredicated: the copy is fresh and read only under this predicate, and
            // copy propagation then removes it even inside a loop.
            self.emit_unpredicated(OpR::Mov { d, s: SrcR::Reg(src) });
            out[k] = d;
        }
        Ok(if pick.len() == 1 { Val::R(out[0]) } else { Val::Vec { n: pick.len() as u8, r: out } })
    }

    /// Stores run under the current predicate: lanes outside an `if` keep the old value.
    fn store_var(&mut self, var: u32, comp: u32, v: Val) -> Result<(), Error> {
        let regs = self.fvars.get(&var).cloned().ok_or(Error::BadId(var))?;
        // Record what the variable now holds (a vector store forgets it).
        match (comp, v) {
            (ALL, Val::Vec { .. }) => {
                for c in 0..regs.len() as u32 {
                    self.known.remove(&(var, c));
                }
            }
            (c, v) => {
                let c = if c == ALL { 0 } else { c };
                match v {
                    Val::K(_) | Val::R(_) => {
                        self.known.insert((var, c), (v, self.pred));
                    }
                    _ => {
                        self.known.remove(&(var, c));
                    }
                }
            }
        }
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

    /// IEEE half (low or high 16 bits of `x`) to f32, exactly (infinities and NaNs too).
    fn half_to_f32(&mut self, x: VReg, high: bool) -> VReg {
        let d = (self.val(1), 0);
        self.emit(OpR::Hadd2F32 { d, s: x, high });
        d
    }

    /// u32 to f32, correctly rounded, without a conversion unit: each 16-bit half becomes
    /// exact through the 2^23 magic number, and one FFMA (hi * 65536 + lo) rounds once.
    fn u32_to_f32(&mut self, v: Val) -> Result<Val, Error> {
        if let Val::K(k) = v {
            return Ok(Val::K((k as f32).to_bits()));
        }
        let s = self.reg(v)?;
        let d = (self.val(1), 0);
        self.emit(OpR::I2fp { d, s, signed: false });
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
            builtin::SUBGROUP_LOCAL_INVOCATION_ID => {
                let d = (self.val(1), 0);
                self.emit(OpR::S2r { d, sr: sm86::SR_LANEID });
                d
            }
            _ => return Err(Error::Shape("unsupported built-in")),
        };
        // A value made inside a loop or an `if` may not exist on every path after it.
        if self.pred.is_none() && self.loop_depth == 0 {
            self.builtin_cache.insert((kind, comp), v);
        }
        Ok(Val::R(v))
    }

    /// A shared-memory element: register and displacement for LDS/STS.
    fn shared_address(&mut self, base: u32, index: Opnd) -> (VReg, i32) {
        match index {
            Opnd::K(k) => (VRZ, (base + 4 * k) as i32),
            Opnd::R(r) => {
                let a = (self.val(1), 0);
                self.emit(OpR::Imad { d: a, a: r, b: SrcR::Imm(4), c: VRZ, signed: true });
                (a, base as i32)
            }
        }
    }

    /// The 64-bit address of a storage-buffer element.
    fn address(&mut self, binding: u32, index: Opnd, stride: u32, offset: u32) -> Result<(VReg, i32), Error> {
        let cb = *self.bases.get(&binding).ok_or(Error::Shape("buffer base"))?;
        // LDG/STG carry a signed 24-bit displacement; larger member offsets are refused
        // rather than silently truncated (folding them into the address is stage V2).
        if offset >= 1 << 23 {
            return Err(Error::Shape("buffer member offset of 8 MiB or more (stage V2)"));
        }
        match index {
            Opnd::K(k) => {
                let off = (k as u64) * stride as u64 + offset as u64;
                if off < (1 << 23) {
                    // The base itself: 0 * 0 + c[base].
                    let key = (binding, VRZ, 0, self.pred);
                    if let Some(&v) = self.addr_cache.get(&key) {
                        return Ok(((v, 0), off as i32));
                    }
                    let v = self.val(2);
                    self.emit(OpR::ImadWideCb { d: (v, 0), a: VRZ, b: VRZ, off: cb, signed: false });
                    self.addr_cache.insert(key, v);
                    return Ok(((v, 0), off as i32));
                }
                let v = self.val(2);
                let r = self.reg(Val::K(k))?;
                let s = self.reg(Val::K(stride))?;
                self.emit(OpR::ImadWideCb { d: (v, 0), a: r, b: s, off: cb, signed: false });
                Ok(((v, 0), offset as i32))
            }
            Opnd::R(r) => {
                let key = (binding, r, stride, self.pred);
                if let Some(&v) = self.addr_cache.get(&key) {
                    return Ok(((v, 0), offset as i32));
                }
                let v = self.val(2);
                let s = self.reg(Val::K(stride))?;
                self.emit(OpR::ImadWideCb { d: (v, 0), a: r, b: s, off: cb, signed: false });
                self.addr_cache.insert(key, v);
                Ok(((v, 0), offset as i32))
            }
        }
    }

    /// Forgets what holds only along straight-line code: at a label control can arrive
    /// from more than one place.
    fn join(&mut self) {
        self.known.clear();
        self.addr_cache.clear();
    }
}

/// Integer ops on two constants, as the shader would compute them.
fn fold_int(opc: u16, x: u32, y: u32) -> Option<u32> {
    Some(match opc {
        op::I_ADD => x.wrapping_add(y),
        op::I_SUB => x.wrapping_sub(y),
        op::I_MUL => x.wrapping_mul(y),
        op::BITWISE_AND => x & y,
        op::BITWISE_OR => x | y,
        op::BITWISE_XOR => x ^ y,
        // SPIR-V leaves shifts by 32 or more undefined; fold only the defined ones.
        op::SHIFT_LEFT_LOGICAL if y < 32 => x << y,
        op::SHIFT_RIGHT_LOGICAL if y < 32 => x >> y,
        op::SHIFT_RIGHT_ARITHMETIC if y < 32 => ((x as i32) >> y) as u32,
        _ => return None,
    })
}

fn binop_int(l: &mut Lower, opc: u16, ty: u32, x: Val, y: Val) -> Result<Val, Error> {
    if let (Val::K(a), Val::K(b)) = (x, y) {
        if let Some(k) = fold_int(opc, a, b) {
            return Ok(Val::K(k));
        }
    }
    // Identities: x + 0, x - 0, x * 1, x | 0, x ^ 0, shifts by 0; x * 0 and x & 0.
    let commutes = matches!(opc, op::I_ADD | op::I_MUL | op::BITWISE_AND | op::BITWISE_OR | op::BITWISE_XOR);
    let (x, y) = if commutes && matches!(x, Val::K(_)) && !matches!(y, Val::K(_)) { (y, x) } else { (x, y) };
    if let Val::K(k) = y {
        let same = match opc {
            op::I_ADD | op::I_SUB | op::BITWISE_OR | op::BITWISE_XOR => k == 0,
            op::SHIFT_LEFT_LOGICAL | op::SHIFT_RIGHT_LOGICAL | op::SHIFT_RIGHT_ARITHMETIC => k == 0,
            op::I_MUL => k == 1,
            _ => false,
        };
        if same && matches!(x, Val::R(_)) {
            return Ok(x);
        }
        if k == 0 && matches!(opc, op::I_MUL | op::BITWISE_AND) {
            return Ok(Val::K(0));
        }
    }
    // (r + k) + y is (r + y) + k: the constant stays outermost, so `buf[base + 4 + i]`
    // and `buf[base + 5 + i]` share one address and differ in displacement. The
    // inner sum is a new value; the outer add is still made for other readers.
    if let (op::I_ADD, Val::R(a), Val::R(b)) = (opc, x, y) {
        let (a, b) = if l.sums.contains_key(&a) { (a, b) } else { (b, a) };
        if let Some(&(root, k)) = l.sums.get(&a) {
            if root != VRZ && k != 0 {
                let inner = binop_int(l, op::I_ADD, ty, Val::R(root), Val::R(b))?;
                return binop_int(l, op::I_ADD, ty, inner, Val::K(k));
            }
        }
    }
    let d = (l.val(1), 0);
    if let (Val::R(r), Val::K(k), op::I_ADD | op::I_SUB) = (x, y, opc) {
        let k = if opc == op::I_SUB { k.wrapping_neg() } else { k };
        let (root, k0) = l.sums.get(&r).copied().unwrap_or((r, 0));
        l.sums.insert(d, (root, k0.wrapping_add(k)));
    }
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
    // ptxas's sequence: a reciprocal estimate just under 2^32 / d, one Newton step in
    // integers, the quotient from the high word, then at most two corrections.
    let n = l.reg(x)?;
    let dv = l.reg(y)?;
    let v = |l: &mut Lower| (l.val(1), 0);
    let (f, rc, t, e) = (v(l), v(l), v(l), v(l));
    l.emit(OpR::I2fRp { d: f, s: dv });
    l.emit(OpR::Mufu { d: rc, s: f, f: Mufu::Rcp });
    l.emit(OpR::Iadd3 { d: t, a: rc, b: SrcR::Imm(0x0fff_fffe), c: VRZ, neg_b: false });
    l.emit(OpR::F2iU32 { d: e, s: t });
    let (ne, m, h, e2) = (v(l), v(l), v(l), v(l));
    l.emit(OpR::Iadd3 { d: ne, a: VRZ, b: SrcR::Reg(e), c: VRZ, neg_b: true });
    l.emit(OpR::Imad { d: m, a: ne, b: SrcR::Reg(dv), c: VRZ, signed: false });
    l.emit(OpR::ImadHi { d: h, a: e, b: SrcR::Reg(m), c: VRZ });
    l.emit(OpR::Iadd3 { d: e2, a: e, b: SrcR::Reg(h), c: VRZ, neg_b: false });
    let (q, nq, r) = (v(l), v(l), v(l));
    l.emit(OpR::ImadHi { d: q, a: e2, b: SrcR::Reg(n), c: VRZ });
    l.emit(OpR::Iadd3 { d: nq, a: VRZ, b: SrcR::Reg(q), c: VRZ, neg_b: true });
    l.emit(OpR::Imad { d: r, a: nq, b: SrcR::Reg(dv), c: n, signed: false });
    for last in [false, true] {
        l.emit(OpR::Isetp { p: P_DIV, a: r, b: SrcR::Reg(dv), cmp: Cmp::Ge, signed: false, acc: VPT });
        if !last || rem {
            l.emit_pred(P_DIV, OpR::Iadd3 { d: r, a: r, b: SrcR::Reg(dv), c: VRZ, neg_b: true });
        }
        if !rem {
            l.emit_pred(P_DIV, OpR::Iadd3 { d: q, a: q, b: SrcR::Imm(1), c: VRZ, neg_b: false });
        }
    }
    Ok(Val::R(if rem { r } else { q }))
}

const DECO_NO_CONTRACTION: u32 = 42;

/// SPIR-V's SignedZeroInfNanPreserve execution mode.
const EXEC_MODE_SIGNED_ZERO_INF_NAN_PRESERVE: u32 = 4461;

fn binop_float(l: &mut Lower, opc: u16, x: Val, y: Val) -> Result<Val, Error> {
    // x + 0, x - 0 and x * 1 are x: Vulkan keeps the sign of zero only when the shader
    // asks for it (a running sum starting at 0.0 then needs no add).
    let zero = |v: Val| matches!(v, Val::K(0) | Val::K(0x8000_0000));
    let one = |v: Val| matches!(v, Val::K(0x3f80_0000));
    if !l.signed_zeros {
        match opc {
            op::F_ADD if zero(x) && matches!(y, Val::R(_)) => return Ok(y),
            op::F_ADD | op::F_SUB if zero(y) && matches!(x, Val::R(_)) => return Ok(x),
            _ => {}
        }
    }
    match opc {
        op::F_MUL if one(x) && matches!(y, Val::R(_)) => return Ok(y),
        op::F_MUL if one(y) && matches!(x, Val::R(_)) => return Ok(x),
        _ => {}
    }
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
        l.emit(OpR::Isetp { p, a, b, cmp, signed, acc: VPT });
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
        shared: BTreeMap::new(),
        shared_bytes: 0,
        barriers: 0,
        array_len: BTreeMap::new(),
        label_at: BTreeMap::new(),
        loops: Vec::new(),
        loop_depth: 0,
        bases: BTreeMap::new(),
        builtin_cache: BTreeMap::new(),
        push_bytes: 0,
        fvars: BTreeMap::new(),
        depth: 0,
        known: BTreeMap::new(),
        signed_zeros: false,
        no_contract: BTreeSet::new(),
        precise: BTreeSet::new(),
        sums: BTreeMap::new(),
        addr_cache: BTreeMap::new(),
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
                if arg(1)? == EXEC_MODE_SIGNED_ZERO_INF_NAN_PRESERVE {
                    l.signed_zeros = true;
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
                    DECO_NO_CONTRACTION => {
                        l.no_contract.insert(arg(0)?);
                    }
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
                if i.op == op::TYPE_ARRAY {
                    let n = *l.consts.get(&arg(2)?).ok_or(Error::Shape("array length"))?;
                    l.array_len.insert(arg(0)?, n);
                }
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
                // The base stays in the root table: each address reads it as an
                // IMAD.WIDE constant operand, so no register pair holds it all kernel.
                l.bases.insert(binding, abi::BUFFERS + 8 * binding as u16);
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
            storage::WORKGROUP => {
                let (elem, n) = match l.tys.get(&pointee) {
                    Some(Ty::Array { elem }) => (*elem, *l.array_len.get(&pointee).ok_or(Error::Shape("shared array length"))?),
                    _ => return Err(Error::Shape("shared variable (stage V2: arrays of 32-bit scalars)")),
                };
                l.scalar32(elem)?;
                l.shared.insert(id, l.shared_bytes);
                l.shared_bytes = (l.shared_bytes + 4 * n + 15) & !15;
                l.vals.insert(id, Val::SharedArr { var: id });
            }
            _ => return Err(Error::Shape("unsupported variable storage class")),
        }
    }

    // Pass 2: the entry function's body, with calls inlined.
    let (_, body) = funcs.get(&entry.unwrap_or(0)).ok_or(Error::NoComputeEntry)?;
    run_body(&mut l, &funcs, body, false)?;
    l.code.push(VInstr { pred: None, op: OpR::Exit, target: None });

    // Twice: copies propagated away show more work to be the same.
    for _ in 0..2 {
        common_subexpressions(&mut l.code, l.widths.len(), &l.label_at, &mut l.precise);
        copy_propagate(&mut l.code, l.widths.len(), &l.label_at, &l.loops);
    }
    fuse(&mut l.code, l.widths.len(), &l.label_at, &l.precise);
    copy_propagate(&mut l.code, l.widths.len(), &l.label_at, &l.loops);
    coalesce_moves(&mut l.code, l.widths.len(), &l.label_at);
    dead_code(&mut l.code, l.widths.len(), &l.label_at);
    vector_loads(&mut l);
    // Hoisting predicated work out of loops, and scheduling an `if`'s arms together,
    // save issue slots and latency but keep more values live. Take the most of them
    // that still leaves half an SM's warps resident (or as many as any choice does):
    // past that, latency is hidden by the warps and by the loads issued together.
    let threads: u32 = l.local.iter().product();
    let mut tried = Vec::new();
    for (predicated, arms) in [(true, true), (false, true), (true, false), (false, false)] {
        let (mut code, mut label_at, mut loops) = (l.code.clone(), l.label_at.clone(), l.loops.clone());
        hoist_invariants(&mut code, l.widths.len(), &mut label_at, &mut loops, predicated);
        // Work hoisted from different blocks now shares one: the same constants and
        // offsets made in each `if` arm become one.
        common_subexpressions(&mut code, l.widths.len(), &label_at, &mut l.precise.clone());
        dead_code(&mut code, l.widths.len(), &label_at);
        reorder_virtual(&mut code, &label_at, arms);
        let (out, regs) = allocate(&code, &l.widths, &loops)?;
        tried.push((resident_warps(regs, threads, l.shared_bytes), code, label_at, out, regs));
    }
    let enough = tried.iter().map(|t| t.0).max().unwrap_or(0).min(MIN_RESIDENT_WARPS);
    let pick = tried.iter().position(|t| t.0 >= enough).unwrap_or(0);
    let (_, vcode, label_at, mut code, regs) = tried.swap_remove(pick);
    l.code = vcode;
    l.label_at = label_at;
    // Drop the copies propagated away and the moves allocation made no-ops, then point
    // branches at the compacted positions.
    let keep: Vec<bool> = l
        .code
        .iter()
        .zip(&code)
        .map(|(vi, ins)| !matches!(vi.op, OpR::Nop) && !matches!(ins.op, OpR::Mov { d, s: SrcR::Reg(s) } if d == s))
        .collect();
    let mut new_at = Vec::with_capacity(keep.len() + 1);
    let mut kept = 0usize;
    for &k in &keep {
        new_at.push(kept);
        kept += k as usize;
    }
    new_at.push(kept);
    for (i, vi) in l.code.iter().enumerate() {
        if let Some(t) = vi.target {
            let at = new_at[*l.label_at.get(&t).ok_or(Error::BadId(t))?];
            let rel = (at as i64 - (new_at[i] as i64 + 1)) * 16;
            code[i].op = match code[i].op {
                OpR::Bra { .. } => OpR::Bra { rel },
                OpR::Bssy { b, .. } => OpR::Bssy { b, rel },
                other => other,
            };
        }
    }
    let code: Vec<Instr> = code.into_iter().zip(&keep).filter(|(_, &k)| k).map(|(c, _)| c).collect();
    let code = schedule(code);
    let bytes = sm86::assemble(&code);
    bindings.sort_unstable();
    Ok(Kernel {
        code,
        bytes,
        regs,
        local_size: l.local,
        bindings,
        push_bytes: l.push_bytes,
        shared_bytes: l.shared_bytes,
        barriers: l.barriers,
    })
}

/// Four 32-bit loads of neighbouring words, 16-byte aligned, from one address under
/// one predicate in one block with no store between: one LDG.E.128 into four
/// consecutive registers, whose readers then read those.
fn vector_loads(l: &mut Lower) {
    let labels: BTreeSet<usize> = l.label_at.values().copied().collect();
    let (defs, _, wide) = def_counts(&l.code, l.widths.len());
    let zeros = known_zeros(&l.code, l.widths.len());
    let aligned = |a: VReg| a.1 == 0 && zeros[a.0 as usize] >= 4;
    let mut start = 0;
    while start < l.code.len() {
        let mut end = start + 1;
        while end < l.code.len() && !labels.contains(&end) && !sched::pinned_op(&l.code[end].op) {
            end += 1;
        }
        // (address, predicate) -> [(position, offset, destination)]
        let mut groups: BTreeMap<(u32, Option<(u8, bool)>), Vec<(usize, i32, VReg)>> = BTreeMap::new();
        let mut renames: Vec<(u32, u32)> = Vec::new();
        for i in start..end {
            match l.code[i].op {
                OpR::Stg { .. } | OpR::Sts { .. } | OpR::BarSync => groups.clear(),
                OpR::Ldg { d, addr, off, mem: Mem::B32 }
                    if aligned(addr) && d.1 == 0 && defs[d.0 as usize] == 1 && !wide[d.0 as usize] =>
                {
                    let g = groups.entry((addr.0, l.code[i].pred)).or_default();
                    g.push((i, off, d));
                    let base = off & !15;
                    let quad: Vec<(usize, i32, VReg)> = (0..4).filter_map(|k| g.iter().find(|e| e.1 == base + 4 * k).copied()).collect();
                    if quad.len() == 4 {
                        let first = quad.iter().map(|e| e.0).min().unwrap_or(i);
                        let v = l.val(4);
                        let pred = l.code[first].pred;
                        l.code[first] = VInstr { pred, op: OpR::Ldg { d: (v, 0), addr, off: base, mem: Mem::B128 }, target: None };
                        for (k, e) in quad.iter().enumerate() {
                            if e.0 != first {
                                l.code[e.0] = VInstr { pred: None, op: OpR::Nop, target: None };
                            }
                            renames.push((e.2 .0, k as u32));
                            let _ = v;
                        }
                        let nv = v;
                        for (src, k) in renames.drain(..) {
                            for vi in l.code.iter_mut() {
                                vi.op = vi.op.map(|r: VReg| if r.0 == src && r != VRZ { (nv, k as u8) } else { r });
                            }
                        }
                        g.retain(|e| !quad.iter().any(|q| q.0 == e.0));
                    }
                }
                _ => {}
            }
        }
        start = end;
    }
}

/// Low bits known to be zero in each value (its low word for a pair), over every
/// definition, iterated down from "all zero" to a fixed point. Buffer bases are 16-byte
/// aligned (Satin's root table refuses others), so an address made from the root
/// table has at least 4 more.
fn known_zeros(code: &[VInstr], nvals: usize) -> Vec<u32> {
    let mut z = alloc::vec![32u32; nvals];
    let of = |z: &[u32], r: VReg| if r == VRZ { 32 } else if r.1 != 0 { 0 } else { z[r.0 as usize] };
    let src = |z: &[u32], s: SrcR<VReg>| match s {
        SrcR::Reg(r) => of(z, r),
        SrcR::Imm(k) => k.trailing_zeros(),
        SrcR::Cbuf { .. } => 0,
    };
    loop {
        let mut changed = false;
        for vi in code {
            let (d, v) = match vi.op {
                OpR::Mov { d, s } => (d, src(&z, s)),
                OpR::Imad { d, a, b, c, .. } => (d, (of(&z, a) + src(&z, b)).min(of(&z, c)).min(32)),
                OpR::Iadd3 { d, a, b, c, .. } => (d, of(&z, a).min(src(&z, b)).min(of(&z, c))),
                OpR::Lop3 { d, a, b, c, lut: 0xc0 } if c == VRZ => (d, of(&z, a).max(src(&z, b))),
                OpR::Shf { d, a, s: SrcR::Imm(k), right: false, .. } => (d, (of(&z, a) + k).min(32)),
                OpR::ImadWideCb { d, a, b, .. } => (d, (of(&z, a) + of(&z, b)).min(4)),
                _ => {
                    // Anything else: nothing known about what it writes.
                    vi.op.regs(&mut |r: VReg, def, _| {
                        if def && r != VRZ && z[r.0 as usize] != 0 {
                            z[r.0 as usize] = 0;
                            changed = true;
                        }
                    });
                    continue;
                }
            };
            if d == VRZ || d.1 != 0 {
                continue;
            }
            if v < z[d.0 as usize] {
                z[d.0 as usize] = v;
                changed = true;
            }
        }
        if !changed {
            return z;
        }
    }
}

/// Half of the 48 warps a GA10x SM can hold.
const MIN_RESIDENT_WARPS: u32 = 24;

/// Warps of this kernel an Ampere GA10x SM holds at once: 64K registers allocated per
/// warp in 256s, at most 1536 threads, 16 workgroups and 100 KiB of shared memory.
fn resident_warps(regs: u32, threads: u32, shared: u32) -> u32 {
    let warps = threads.div_ceil(32).max(1);
    let per_warp = (regs.max(1) * 32).div_ceil(256) * 256;
    let by_regs = 65536 / (per_warp * warps);
    let by_threads = 1536 / (warps * 32);
    let by_shared = if shared == 0 { 16 } else { (100 * 1024) / shared };
    by_regs.min(by_threads).min(by_shared).min(16) * warps
}

/// Trips at most this many, and at most this much SPIR-V lowered in all, for a loop to
/// be unrolled.
const UNROLL_TRIPS: u32 = 8;
const UNROLL_OPS: usize = 640;

/// A loop at `body[at]` (its header label) worth unrolling: innermost, straight-line
/// (no `if`, return or call), counting a local variable `v` from a constant set just
/// before the loop by a constant step, while `v <op> constant`, with `v` stored nowhere
/// else in it. Returns the merge label's position, the trip count and the exit test's
/// position.
fn plan_unroll(l: &Lower, body: &[(u16, Vec<u32>)], headers: &BTreeMap<u32, u32>, at: usize) -> Option<(usize, u32, usize)> {
    let (o, a) = &body[at];
    if *o != op::LABEL {
        return None;
    }
    let merge = *headers.get(a.first()?)?;
    let end = (at + 1..body.len()).find(|&k| body[k].0 == op::LABEL && body[k].1.first() == Some(&merge))?;
    let range = &body[at + 1..end];
    let count = |want: u16| range.iter().filter(|(o, _)| *o == want).count();
    if count(op::LOOP_MERGE) != 1 || count(op::BRANCH_CONDITIONAL) != 1 {
        return None;
    }
    let refused = [op::SELECTION_MERGE, op::RETURN, op::RETURN_VALUE, op::FUNCTION_CALL, op::CONTROL_BARRIER];
    if range.iter().any(|(o, _)| refused.contains(o)) {
        return None;
    }
    let def = |id: u32| range.iter().find(|(o, a)| *o != op::STORE && *o != op::BRANCH_CONDITIONAL && a.get(1) == Some(&id));
    let load_of = |id: u32| match def(id) {
        Some((op::LOAD, a)) => a.get(2).copied(),
        _ => None,
    };
    // The exit test: `v <op> limit`, true into the next block, false to the merge.
    let bc = range.iter().position(|(o, _)| *o == op::BRANCH_CONDITIONAL)?;
    let br = &range[bc].1;
    let label_after = |k: usize| range.get(k + 1).filter(|(o, _)| *o == op::LABEL).and_then(|(_, a)| a.first().copied());
    if br.get(2) != Some(&merge) || br.get(1).copied() != label_after(bc) {
        return None;
    }
    // Blocks run in the order written: each branch goes to the next block, except the
    // one back edge, which ends the loop's code.
    for (k, (o, b)) in range.iter().enumerate() {
        if *o == op::BRANCH && b.first().copied() != label_after(k) && !(b.first() == a.first() && k + 1 == range.len()) {
            return None;
        }
    }
    let (cmp, ca) = def(*br.first()?)?;
    let var = load_of(*ca.get(2)?)?;
    let limit = *l.consts.get(ca.get(3)?)?;
    // A scalar local variable of this function.
    let scalar = body.iter().any(|(o, a)| {
        *o == op::VARIABLE
            && a.get(1) == Some(&var)
            && a.get(2) == Some(&storage::FUNCTION)
            && match a.first().and_then(|t| l.tys.get(t)) {
                Some(Ty::Ptr { pointee }) => matches!(l.tys.get(pointee), Some(Ty::Int { width: 32, .. })),
                _ => false,
            }
    });
    if !scalar {
        return None;
    }
    // `v` is reached only through itself: no access chains into it.
    let names_var = |(o, a): &(u16, Vec<u32>)| *o == op::ACCESS_CHAIN && a.get(2) == Some(&var);
    if range.iter().any(names_var) {
        return None;
    }
    // One store to v in the loop, after the exit test (the trip count below assumes
    // the test reads the value from before the step): v + step.
    let stores: Vec<(usize, &Vec<u32>)> =
        range.iter().enumerate().filter(|(_, (o, a))| *o == op::STORE && a.first() == Some(&var)).map(|(k, (_, a))| (k, a)).collect();
    let [(st_at, st)] = stores.as_slice() else { return None };
    if *st_at < bc {
        return None;
    }
    let (add, aa) = def(*st.get(1)?)?;
    let step = match *add {
        op::I_ADD if load_of(*aa.get(2)?) == Some(var) => *l.consts.get(aa.get(3)?)?,
        op::I_ADD if load_of(*aa.get(3)?) == Some(var) => *l.consts.get(aa.get(2)?)?,
        op::I_SUB if load_of(*aa.get(2)?) == Some(var) => l.consts.get(aa.get(3)?)?.wrapping_neg(),
        _ => return None,
    };
    // The start: the last store to v in the block that branches into the header.
    if !matches!(body.get(at.checked_sub(1)?), Some((op::BRANCH, b)) if b.first() == a.first()) {
        return None;
    }
    let mut start = None;
    for k in (0..at).rev() {
        let (o, b) = &body[k];
        if *o == op::LABEL {
            break;
        }
        if *o == op::FUNCTION_CALL || (*o == op::ACCESS_CHAIN && b.get(2) == Some(&var)) {
            return None;
        }
        if *o == op::STORE && b.first() == Some(&var) {
            start = Some(*l.consts.get(b.get(1)?)?);
            break;
        }
    }
    let mut v = start?;
    let holds = |v: u32| match *cmp {
        op::U_LESS_THAN => Some(v < limit),
        op::U_LESS_THAN_EQUAL => Some(v <= limit),
        op::U_GREATER_THAN => Some(v > limit),
        op::U_GREATER_THAN_EQUAL => Some(v >= limit),
        op::S_LESS_THAN => Some((v as i32) < limit as i32),
        op::S_LESS_THAN_EQUAL => Some((v as i32) <= limit as i32),
        op::S_GREATER_THAN => Some((v as i32) > limit as i32),
        op::S_GREATER_THAN_EQUAL => Some((v as i32) >= limit as i32),
        op::I_NOT_EQUAL => Some(v != limit),
        _ => None,
    };
    let mut trips = 0u32;
    while holds(v)? {
        trips += 1;
        if trips > UNROLL_TRIPS || trips as usize * (end - at) > UNROLL_OPS {
            return None;
        }
        v = v.wrapping_add(step);
    }
    (trips > 0).then_some((end, trips, at + 1 + bc))
}

/// Lowers one function body. `callee` bodies are inlined at their call: a single block,
/// run under the caller's predicate, ending in `OpReturn` or `OpReturnValue`.
fn run_body(l: &mut Lower, funcs: &Funcs, body: &[(u16, Vec<u32>)], callee: bool) -> Result<Option<Val>, Error> {
    // Block order and loop structure, so branches know which block comes next and loop
    // headers get their BSSY before the header's code.
    let order: Vec<u32> = body.iter().filter(|(o, _)| *o == op::LABEL).filter_map(|(_, a)| a.first().copied()).collect();
    let mut headers: BTreeMap<u32, u32> = BTreeMap::new();
    let mut cur_label = 0u32;
    for (o, a) in body {
        match *o {
            op::LABEL => cur_label = a.first().copied().unwrap_or(0),
            op::LOOP_MERGE => {
                headers.insert(cur_label, a.first().copied().ok_or(Error::Truncated)?);
            }
            _ => {}
        }
    }
    // Labels up to and including each position, and the order the body is lowered
    // in: small loops with a fixed trip count are lowered once per trip.
    let mut label_no = Vec::with_capacity(body.len());
    let mut n = 0usize;
    for (o, _) in body {
        n += (*o == op::LABEL) as usize;
        label_no.push(n);
    }
    let mut seq: Vec<(usize, bool)> = Vec::with_capacity(body.len());
    let mut i = 0;
    while i < body.len() {
        if let Some((end, trips, test)) = plan_unroll(l, body, &headers, i) {
            for _ in 0..trips {
                seq.extend((i..end).map(|k| (k, true)));
            }
            // The header runs once more, for the test that ends the loop: its values
            // may be used after it.
            seq.extend((i..=test).map(|k| (k, true)));
            i = end;
        } else {
            seq.push((i, false));
            i += 1;
        }
    }
    // Open loops: (merge label, convergence barrier, BSSY position).
    let mut open: Vec<(u32, u8, usize)> = Vec::new();
    let mut block = 0usize;
    let mut first_label = true;
    for &(at, unrolled) in &seq {
        let (opc, a) = &body[at];
        let opc = *opc;
        let arg = |n: usize| a.get(n).copied().ok_or(Error::Truncated);
        let next = order.get(block).copied();
        if unrolled {
            // One trip of an unrolled loop: straight-line code, so its labels, loop
            // merge, exit test and back edge are not lowered.
            match opc {
                op::LABEL => {
                    if l.pred.is_some() {
                        return Err(Error::Shape("loop inside an if"));
                    }
                    block = label_no[at];
                    continue;
                }
                op::LOOP_MERGE | op::BRANCH_CONDITIONAL | op::BRANCH => continue,
                _ => {}
            }
        }
        match opc {
            op::LABEL => {
                let id = arg(0)?;
                block = label_no[at];
                if first_label {
                    // A callee's entry continues the caller's straight-line code.
                    first_label = false;
                    if !callee {
                        l.pred = None;
                        l.join();
                    }
                    continue;
                }
                l.join();
                if callee {
                    return Err(Error::Shape("called function with branches (stage V2)"));
                }
                if let Some(&merge) = headers.get(&id) {
                    if l.pred.is_some() {
                        return Err(Error::Shape("loop inside an if"));
                    }
                    let b = open.len() as u8;
                    if b >= 16 {
                        return Err(Error::Shape("loops nested more than 16 deep"));
                    }
                    open.push((merge, b, l.code.len()));
                    l.code.push(VInstr { pred: None, op: OpR::Bssy { b, rel: 0 }, target: Some(merge) });
                    l.loop_depth += 1;
                }
                l.label_at.insert(id, l.code.len());
                if open.last().map(|o| o.0) == Some(id) {
                    let (_, b, start) = open.pop().unwrap_or((0, 0, 0));
                    l.code.push(VInstr { pred: None, op: OpR::Bsync { b }, target: None });
                    l.loops.push((start, l.code.len() - 1));
                    l.loop_depth -= 1;
                }
                l.pred = l.label_pred.get(&id).copied().flatten();
            }
            op::LOOP_MERGE => {}
            op::SELECTION_MERGE => {
                if l.pred.is_some() {
                    return Err(Error::Shape("nested if (stage V3)"));
                }
                l.pending_merge = Some(arg(0)?);
            }
            op::BRANCH_CONDITIONAL => {
                let p = match l.get(arg(0)?)? {
                    Val::P(p) => p,
                    _ => return Err(Error::Shape("condition")),
                };
                let (t, f) = (arg(1)?, arg(2)?);
                if let Some(merge) = l.pending_merge.take() {
                    // A selection: both arms run as predicated code.
                    if t != merge {
                        l.label_pred.insert(t, Some((p, false)));
                    }
                    if f != merge {
                        l.label_pred.insert(f, Some((p, true)));
                    }
                    l.label_pred.insert(merge, None);
                } else {
                    // A loop's exit test: a real branch.
                    if l.pred.is_some() {
                        return Err(Error::Shape("loop test inside an if"));
                    }
                    if Some(t) == next {
                        l.code.push(VInstr { pred: Some((p, true)), op: OpR::Bra { rel: 0 }, target: Some(f) });
                    } else {
                        l.code.push(VInstr { pred: Some((p, false)), op: OpR::Bra { rel: 0 }, target: Some(t) });
                        if Some(f) != next {
                            l.code.push(VInstr { pred: None, op: OpR::Bra { rel: 0 }, target: Some(f) });
                        }
                    }
                }
            }
            op::BRANCH => {
                let target = arg(0)?;
                if l.pred.is_some() {
                    // The end of a predicated arm: only to its merge.
                    if l.label_pred.get(&target) != Some(&None) {
                        return Err(Error::Shape("branch out of an if (break/continue are stage V3)"));
                    }
                } else if Some(target) != next {
                    // Backward only to a loop header (the continue block's back edge).
                    if l.label_at.contains_key(&target) && !headers.contains_key(&target) {
                        return Err(Error::Shape("unstructured back edge"));
                    }
                    l.code.push(VInstr { pred: None, op: OpR::Bra { rel: 0 }, target: Some(target) });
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
                if !open.is_empty() {
                    return Err(Error::Shape("return inside a loop (stage V3)"));
                }
                match l.pred {
                    Some((p, n)) => l.code.push(VInstr { pred: Some((p, n)), op: OpR::Exit, target: None }),
                    // The last block falls into the final EXIT.
                    None if next.is_some() => l.code.push(VInstr { pred: None, op: OpR::Exit, target: None }),
                    None => {}
                }
            }
            op::CONTROL_BARRIER => {
                if l.pred.is_some() {
                    return Err(Error::Shape("barrier() inside an if"));
                }
                l.emit_unpredicated(OpR::BarSync);
                l.barriers = 1;
            }
            op::GROUP_NON_UNIFORM_F_ADD => {
                let (scope, group) = (l.consts.get(&arg(2)?).copied(), arg(3)?);
                if scope != Some(3) || group != 0 {
                    return Err(Error::Shape("subgroup add (stage V2: subgroup scope, reduce)"));
                }
                // The butterfly reads all 32 lanes, so every lane of the warp must be here:
                // full warps only, and not inside an `if`. An earlier `return` must be
                // warp-uniform (Zebra's matvec returns whole rows, one warp each); Bobbin
                // cannot prove that yet, so it is the shader's contract until V2.1.
                if l.local.iter().product::<u32>() % 32 != 0 {
                    return Err(Error::Shape("subgroup add needs a workgroup of whole 32-lane warps"));
                }
                if l.pred.is_some() {
                    return Err(Error::Shape("subgroup add where some lanes are inactive"));
                }
                let x = l.get(arg(4)?)?;
                let mut v = l.reg(x)?;
                for lane in [16u8, 8, 4, 2, 1] {
                    let t = (l.val(1), 0);
                    l.emit(OpR::ShflBfly { d: t, a: v, lane });
                    let n = (l.val(1), 0);
                    l.emit(OpR::Fadd { d: n, a: v, b: SrcR::Reg(t), neg_b: false });
                    v = n;
                }
                l.vals.insert(arg(1)?, Val::R(v));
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
                    Val::BuiltinPtr { kind: builtin::SUBGROUP_LOCAL_INVOCATION_ID } => {
                        l.builtin_comp(builtin::SUBGROUP_LOCAL_INVOCATION_ID, 0)?
                    }
                    Val::BuiltinPtr { kind } => Val::BuiltinVec { kind },
                    Val::SharedPtr { base, index } => {
                        let (addr, off) = l.shared_address(base, index);
                        let d = (l.val(1), 0);
                        l.emit(OpR::Lds { d, addr, off });
                        Val::R(d)
                    }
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
                    Val::SharedPtr { base, index } => {
                        let v = l.get(obj)?;
                        let data = l.reg(v)?;
                        let (addr, off) = l.shared_address(base, index);
                        l.emit(OpR::Sts { addr, data, off });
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
                                let mut offset = offset;
                                let index = match l.get(idx[1])? {
                                    Val::K(k) => Opnd::K(k),
                                    // `buf[r + k]`: `buf[r]`'s address, k elements on. (The
                                    // shader's 32-bit index wrapping past 2^32 elements is
                                    // out of bounds either way.)
                                    Val::R(r) => match l.sums.get(&r).copied() {
                                        Some((root, k)) if root != VRZ && (k as u64) * (stride as u64) + (offset as u64) < 1 << 23 => {
                                            offset += k * stride;
                                            Opnd::R(root)
                                        }
                                        _ => Opnd::R(r),
                                    },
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
                    Val::SharedArr { var } if idx.len() == 1 => {
                        let base = *l.shared.get(&var).ok_or(Error::BadId(var))?;
                        let index = match l.get(idx[0])? {
                            Val::K(k) => Opnd::K(k),
                            other => Opnd::R(l.reg(other)?),
                        };
                        Val::SharedPtr { base, index }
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
            op::F_DIV => {
                let (x, y) = (l.get(arg(2)?)?, l.get(arg(3)?)?);
                let yr = l.reg(y)?;
                let r = (l.val(1), 0);
                l.emit(OpR::Mufu { d: r, s: yr, f: Mufu::Rcp });
                let v = if matches!(x, Val::K(0x3f80_0000)) {
                    r
                } else {
                    let xr = l.reg(x)?;
                    let d = (l.val(1), 0);
                    l.emit(OpR::Fmul { d, a: xr, b: SrcR::Reg(r) });
                    d
                };
                l.vals.insert(arg(1)?, Val::R(v));
            }
            op::EXT_INST if l.glsl == Some(arg(2)?) && matches!(arg(3)?, GLSL_EXP | GLSL_INVERSE_SQRT) => {
                let v = l.get(arg(4)?)?;
                let x = l.reg(v)?;
                let d = (l.val(1), 0);
                if arg(3)? == GLSL_EXP {
                    let t = (l.val(1), 0);
                    l.emit(OpR::Fmul { d: t, a: x, b: SrcR::Imm(LOG2E) });
                    l.emit(OpR::Mufu { d, s: t, f: Mufu::Ex2 });
                } else {
                    l.emit(OpR::Mufu { d, s: x, f: Mufu::Rsq });
                }
                l.vals.insert(arg(1)?, Val::R(d));
            }
            op::EXT_INST if l.glsl == Some(arg(2)?) && arg(3)? == GLSL_FMAX => {
                let (x, y) = (l.get(arg(4)?)?, l.get(arg(5)?)?);
                let (a, b) = l.ab(x, y)?;
                let d = (l.val(1), 0);
                l.emit(OpR::Fmnmx { d, a, b, max: true });
                l.vals.insert(arg(1)?, Val::R(d));
            }
            op::F_ADD | op::F_SUB | op::F_MUL => {
                if !l.is_float(arg(0)?) {
                    return Err(Error::Shape("float op type"));
                }
                let (x, y) = (l.get(arg(2)?)?, l.get(arg(3)?)?);
                let v = binop_float(l, opc, x, y)?;
                if let (true, Val::R(r)) = (l.no_contract.contains(&arg(1)?), v) {
                    l.precise.insert(r.0);
                }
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


/// A reference to a value: (value, position, reads it). Uses at a position come
/// before its defs, so `r = r * 2 + t` reads the old `r`.
type Ref = (usize, usize, bool);

/// Live ranges as (first, last) code positions. Loops widen only what crosses their
/// back edge: a value made before the loop and used in it lives to the loop's end; one
/// read in the loop before it is written there (carried from the last iteration) lives
/// through the whole loop. Temporaries of one iteration keep their short range.
fn ranges(n: usize, refs: &mut [Ref], loops: &[(usize, usize)]) -> Vec<Option<(usize, usize)>> {
    refs.sort_by_key(|&(v, i, read)| (v, i, !read));
    let mut r: Vec<Option<(usize, usize)>> = alloc::vec![None; n];
    let mut spans: Vec<(usize, usize)> = alloc::vec![(0, 0); n];
    let mut k = 0;
    while k < refs.len() {
        let v = refs[k].0;
        let start = k;
        while k < refs.len() && refs[k].0 == v {
            k += 1;
        }
        spans[v] = (start, k);
        r[v] = Some((refs[start].1, refs[k - 1].1));
    }
    // Inner loops first (they end earlier for the same start, and start later).
    let mut ls: Vec<(usize, usize)> = loops.to_vec();
    ls.sort_by_key(|&(s, e)| (e - s, s));
    for &(s, e) in &ls {
        for v in 0..n {
            let Some((first, last)) = r[v] else { continue };
            if last < s || first > e {
                continue;
            }
            let (a, b) = spans[v];
            let Some(inside) = refs[a..b].iter().find(|x| x.1 >= s && x.1 <= e) else { continue };
            if first < s {
                r[v] = Some((first, last.max(e)));
            } else if inside.2 || last > e {
                // Read before written here, or written here and read after the loop: the
                // exit may come after the loop's head ran again, so the value crosses it.
                r[v] = Some((s, last.max(e)));
            }
        }
    }
    r
}

/// Predicates an instruction names, as references.
fn pred_refs(vi: &VInstr, i: usize, out: &mut Vec<Ref>) {
    let mut add = |p: u8, read: bool| {
        if p < VP_USER_MAX {
            out.push((p as usize, i, read))
        }
    };
    if let Some((p, _)) = vi.pred {
        add(p, true);
    }
    match vi.op {
        OpR::Isetp { p, acc, .. } => {
            add(acc, true);
            add(p, false);
        }
        OpR::Fsetp { p, .. } => add(p, false),
        _ => {}
    }
}

fn phys_pred(map: &[u8], p: u8) -> u8 {
    match p {
        VPT => sm86::PT,
        P_DIV => 6,
        P_DIV_BIG => 5,
        P_DIV_FIX => 4,
        v => map[v as usize],
    }
}

/// Linear scan over `first..=last` ranges, `slots` registers wide. Returns each
/// value's first register and the highest register used.
fn scan(ranges: &[Option<(usize, usize)>], widths: &dyn Fn(usize) -> usize, slots: usize, len: usize) -> Result<(Vec<u8>, usize), Error> {
    let mut starts: Vec<Vec<usize>> = alloc::vec![Vec::new(); len + 1];
    for (v, r) in ranges.iter().enumerate() {
        if let Some((a, _)) = r {
            starts[*a].push(v);
        }
    }
    let mut phys = alloc::vec![0u8; ranges.len()];
    let mut owner: Vec<Option<usize>> = alloc::vec![None; slots];
    let mut high = 0usize;
    for (i, st) in starts.iter().enumerate() {
        // Values last used here (or earlier) give up their registers; one starting here may
        // reuse them, as an instruction reads its sources before writing its result.
        for o in owner.iter_mut() {
            if let Some(v) = *o {
                if ranges[v].map_or(true, |r| r.1 <= i && r.0 != i) {
                    *o = None;
                }
            }
        }
        for &v in st {
            let w = widths(v);
            let align = if w >= 2 { w.min(4) } else { 1 };
            let mut r = 0;
            let mut found = None;
            while r + w <= slots {
                if (r..r + w).all(|x| owner[x].is_none()) {
                    found = Some(r);
                    break;
                }
                r += align;
            }
            let r = found.ok_or(Error::Shape("out of registers (no spilling yet)"))?;
            for x in r..r + w {
                owner[x] = Some(v);
            }
            phys[v] = r as u8;
            high = high.max(r + w);
        }
    }
    Ok((phys, high))
}

/// List scheduling before allocation, where only true dependences constrain the
/// order (after allocation, reused registers add false ones). Blocks are the runs
/// between branch targets and control flow, so positions of labels and loops stay.
fn reorder_virtual(code: &mut [VInstr], label_at: &BTreeMap<u32, usize>, arms: bool) {
    // With `arms`, only branch targets split blocks: an `if`'s arms are predicated
    // straight-line code, so their loads can issue together (the dependences already
    // treat a predicated write as keeping the old value).
    let labels: BTreeSet<usize> = if arms {
        code.iter().filter_map(|vi| vi.target).filter_map(|t| label_at.get(&t).copied()).collect()
    } else {
        label_at.values().copied().collect()
    };
    let key = |r: VReg, k: u8| (r.0 as u64) << 8 | (r.1 + k) as u64;
    let mut start = 0;
    while start < code.len() {
        if sched::pinned_op(&code[start].op) {
            start += 1;
            continue;
        }
        let mut end = start + 1;
        while end < code.len() && !sched::pinned_op(&code[end].op) && !labels.contains(&end) {
            end += 1;
        }
        let nodes: Vec<sched::Node> = code[start..end]
            .iter()
            .map(|vi| {
                let mut n = sched::Node::new(&vi.op);
                vi.op.regs(&mut |r: VReg, def, w| {
                    if r != VRZ {
                        for k in 0..w {
                            if def { n.writes.push(key(r, k)) } else { n.reads.push(key(r, k)) }
                        }
                    }
                });
                if let Some((p, _)) = vi.pred {
                    n.predicated = true;
                    n.pred_reads.push(p as u64);
                }
                match vi.op {
                    OpR::Isetp { p, acc, .. } => {
                        if acc != VPT {
                            n.pred_reads.push(acc as u64);
                        }
                        n.pred_writes.push(p as u64);
                    }
                    OpR::Fsetp { p, .. } => n.pred_writes.push(p as u64),
                    _ => {}
                }
                n
            })
            .collect();
        let order = sched::order(&nodes);
        let block: Vec<VInstr> = order.iter().map(|&i| code[start + i]).collect();
        code[start..end].copy_from_slice(&block);
        start = end;
    }
}

/// Work whose results nobody reads becomes `Nop`, until nothing more goes: pure ALU
/// work, loads and conditions (stores, barriers, shuffles' partners and control flow
/// stay). A register is dead when no instruction reads any word of it.
fn dead_code(code: &mut [VInstr], nvals: usize, label_at: &BTreeMap<u32, usize>) {
    let labels: BTreeSet<usize> = label_at.values().copied().collect();
    let removable = |op: &OpR<VReg>| {
        matches!(
            op,
            OpR::Mov { .. }
                | OpR::Imad { .. }
                | OpR::ImadWide { .. }
                | OpR::ImadWideCb { .. }
                | OpR::ImadHi { .. }
                | OpR::Iadd3 { .. }
                | OpR::Lop3 { .. }
                | OpR::Shf { .. }
                | OpR::Fadd { .. }
                | OpR::Fmul { .. }
                | OpR::Ffma { .. }
                | OpR::Fmnmx { .. }
                | OpR::I2fp { .. }
                | OpR::Hadd2F32 { .. }
                | OpR::I2fRp { .. }
                | OpR::F2iU32 { .. }
                | OpR::Mufu { .. }
                | OpR::S2r { .. }
                | OpR::Ldg { .. }
                | OpR::Lds { .. }
                | OpR::Isetp { .. }
                | OpR::Fsetp { .. }
        )
    };
    loop {
        let (_, reads, _) = def_counts(code, nvals);
        let mut pred_read = [false; 256];
        for vi in code.iter() {
            if let Some((p, _)) = vi.pred {
                pred_read[p as usize] = true;
            }
            if let OpR::Isetp { acc, .. } = vi.op {
                pred_read[acc as usize] = true;
            }
        }
        let mut changed = false;
        for vi in code.iter_mut() {
            if !removable(&vi.op) {
                continue;
            }
            let mut live = false;
            vi.op.regs(&mut |r: VReg, def, _| live |= def && r != VRZ && reads[r.0 as usize] > 0);
            match vi.op {
                OpR::Isetp { p, .. } | OpR::Fsetp { p, .. } => live |= p == VPT || pred_read[p as usize],
                _ => {}
            }
            if !live {
                *vi = VInstr { pred: None, op: OpR::Nop, target: None };
                changed = true;
            }
        }
        // A write overwritten in the same block before anything reads it (a variable
        // assigned on every trip of an unrolled loop, its first value never read).
        for i in 0..code.len() {
            if !removable(&code[i].op) || matches!(code[i].op, OpR::Isetp { .. } | OpR::Fsetp { .. }) {
                continue;
            }
            let mut dst = None;
            let mut n = 0;
            code[i].op.regs(&mut |r: VReg, def, w| {
                if def {
                    n += 1;
                    dst = (w == 1 && r.1 == 0 && r != VRZ).then_some(r.0);
                }
            });
            let (Some(v), 1) = (dst, n) else { continue };
            let mut k = i + 1;
            let mut dead = false;
            while k < code.len() && !labels.contains(&k) && !sched::pinned_op(&code[k].op) {
                if touches(&code[k], v, false) {
                    break;
                }
                let covers = code[k].pred.is_none() || code[k].pred == code[i].pred;
                if touches(&code[k], v, true) && covers {
                    let mut whole = false;
                    code[k].op.regs(&mut |r: VReg, def, w| whole |= def && r.0 == v && w == 1 && r.1 == 0);
                    dead = whole;
                    break;
                }
                k += 1;
            }
            if dead {
                code[i] = VInstr { pred: None, op: OpR::Nop, target: None };
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
}

/// Loop-invariant code motion: pure ALU work in a loop (predicated or not) whose inputs are
/// all made outside it (or by work already hoisted) runs once, just before the loop's
/// BSSY. Repeated so work leaves nested loops one level at a time.
/// Whether every read of what `code[i]` writes is in `i + 1..e`, under `code[i]`'s
/// predicate, with that predicate not written in between.
fn read_under_own_pred(code: &[VInstr], i: usize, e: usize) -> bool {
    let Some((p, _)) = code[i].pred else { return true };
    let mut d = Vec::new();
    code[i].op.regs(&mut |r: VReg, def, _| {
        if def && r != VRZ {
            d.push(r.0);
        }
    });
    let mut p_written = false;
    for (k, vi) in code.iter().enumerate() {
        let mut reads = false;
        vi.op.regs(&mut |r: VReg, def, _| reads |= !def && d.contains(&r.0));
        if reads && (k <= i || k >= e || p_written || vi.pred != code[i].pred) {
            return false;
        }
        if k > i {
            let mut w = Vec::new();
            pred_refs(vi, k, &mut w);
            p_written |= w.iter().any(|&(q, _, read)| !read && q == p as usize);
        }
    }
    true
}

fn hoist_invariants(code: &mut Vec<VInstr>, nvals: usize, label_at: &mut BTreeMap<u32, usize>, loops: &mut Vec<(usize, usize)>, predicated: bool) {
    let pure = |op: &OpR<VReg>| {
        matches!(
            op,
            OpR::Mov { .. }
                | OpR::Imad { .. }
                | OpR::ImadWide { .. }
                | OpR::ImadWideCb { .. }
                | OpR::ImadHi { .. }
                | OpR::Iadd3 { .. }
                | OpR::Lop3 { .. }
                | OpR::Shf { .. }
                | OpR::Fadd { .. }
                | OpR::Fmul { .. }
                | OpR::Ffma { .. }
                | OpR::Fmnmx { .. }
                | OpR::I2fp { .. }
                | OpR::Hadd2F32 { .. }
        )
    };
    for _ in 0..4 {
        let mut def_at: Vec<Vec<usize>> = alloc::vec![Vec::new(); nvals];
        for (i, vi) in code.iter().enumerate() {
            vi.op.regs(&mut |r: VReg, def, _| {
                if def && r != VRZ && !def_at[r.0 as usize].contains(&i) {
                    def_at[r.0 as usize].push(i);
                }
            });
        }
        // Each instruction's innermost loop.
        let mut inner: Vec<Option<(usize, usize)>> = alloc::vec![None; code.len()];
        for &(s, e) in loops.iter() {
            for k in s + 1..e {
                if inner[k].map_or(true, |(s0, e0)| e0 - s0 > e - s) {
                    inner[k] = Some((s, e));
                }
            }
        }
        let mut to: Vec<Option<usize>> = alloc::vec![None; code.len()];
        let mut any = false;
        for i in 0..code.len() {
            let Some((s, e)) = inner[i] else { continue };
            // Predicated work too, when its result is read only later in the same
            // iteration under the same predicate, unchanged since: then every lane that
            // reads it ran it, and computing it for every lane before the loop is harmless.
            let vi = code[i];
            if !pure(&vi.op) || (vi.pred.is_some() && !(predicated && read_under_own_pred(code, i, e))) {
                continue;
            }
            let mut ok = true;
            let mut ndefs = 0;
            vi.op.regs(&mut |r: VReg, def, _| {
                if r == VRZ {
                    return;
                }
                let at = &def_at[r.0 as usize];
                if def {
                    ndefs += 1;
                    ok &= at.len() == 1;
                } else {
                    // Made outside this loop, or by work leaving it to the same place.
                    ok &= at.iter().all(|&d| d < s || d > e || (d < i && to[d] == Some(s)));
                }
            });
            if ok && ndefs == 1 {
                to[i] = Some(s);
                any = true;
            }
        }
        if !any {
            return;
        }
        let mut out = Vec::with_capacity(code.len());
        let mut start_new = alloc::vec![0usize; code.len() + 1];
        let mut self_new = alloc::vec![0usize; code.len() + 1];
        for i in 0..code.len() {
            start_new[i] = out.len();
            out.extend((0..code.len()).filter(|&k| to[k] == Some(i)).map(|k| VInstr { pred: None, ..code[k] }));
            self_new[i] = out.len();
            if to[i].is_none() {
                out.push(code[i]);
            }
        }
        start_new[code.len()] = out.len();
        self_new[code.len()] = out.len();
        for at in label_at.values_mut() {
            *at = start_new[*at];
        }
        for lp in loops.iter_mut() {
            *lp = (self_new[lp.0], self_new[lp.1]);
        }
        *code = out;
    }
}

/// Two instructions become one when the first's result feeds only the second, in the
/// same block: FMUL into FADD is FFMA (unless `precise`), and IADD3 into IADD3 uses
/// the third operand.
fn fuse(code: &mut [VInstr], nvals: usize, label_at: &BTreeMap<u32, usize>, precise: &BTreeSet<u32>) {
    let labels: BTreeSet<usize> = label_at.values().copied().collect();
    for j in 0..code.len() {
        let (defs, reads, wide) = def_counts(code, nvals);
        let single = |r: VReg| r != VRZ && r.1 == 0 && !wide[r.0 as usize] && defs[r.0 as usize] == 1 && reads[r.0 as usize] == 1;
        // The def of `t`, fusable into code[j].
        let source = |t: VReg| -> Option<usize> {
            if !single(t) {
                return None;
            }
            let mut i = j;
            while i > 0 && !labels.contains(&i) {
                i -= 1;
                if touches(&code[i], t.0, true) {
                    let ok = code[i].pred.is_none() || code[i].pred == code[j].pred;
                    let mut inputs = Vec::new();
                    code[i].op.regs(&mut |r, def, _| if !def && r != VRZ { inputs.push(r.0) });
                    let stable = !(i + 1..j).any(|k| inputs.iter().any(|&v| touches(&code[k], v, true)));
                    return (ok && stable).then_some(i);
                }
                if sched::pinned_op(&code[i].op) {
                    return None;
                }
            }
            None
        };
        let fused = match code[j].op {
            OpR::Fadd { d, a, b, neg_b } if !precise.contains(&d.0) => {
                let mul = |i: usize| match code[i].op {
                    OpR::Fmul { d: t, a, b } if !precise.contains(&t.0) => Some((a, b)),
                    _ => None,
                };
                let from_a = source(a).and_then(|i| Some((i, mul(i)?)));
                let from_b = match b {
                    SrcR::Reg(t) => source(t).and_then(|i| Some((i, mul(i)?))),
                    _ => None,
                };
                match (from_a, from_b, b) {
                    // t + y
                    (Some((i, (a1, b1))), _, SrcR::Reg(y)) if !neg_b => Some((i, OpR::Ffma { d, a: a1, b: b1, c: y })),
                    // y + t
                    (_, Some((i, (a1, b1))), _) if !neg_b => Some((i, OpR::Ffma { d, a: a1, b: b1, c: a })),
                    // y - t, the product's constant negated
                    (_, Some((i, (a1, SrcR::Imm(k)))), _) => Some((i, OpR::Ffma { d, a: a1, b: SrcR::Imm(k ^ 0x8000_0000), c: a })),
                    _ => None,
                }
            }
            OpR::Iadd3 { d, a, b, c: VRZ, neg_b: false } => {
                let add = |i: usize| match code[i].op {
                    OpR::Iadd3 { a, b, c: VRZ, neg_b: false, .. } => Some((a, b)),
                    _ => None,
                };
                let from_a = source(a).and_then(|i| Some((i, add(i)?, b)));
                let from_b = match b {
                    SrcR::Reg(t) => source(t).and_then(|i| Some((i, add(i)?, SrcR::Reg(a)))),
                    _ => None,
                };
                from_a.or(from_b).and_then(|(i, (a1, b1), other)| {
                    let op = match (b1, other) {
                        (SrcR::Imm(x), SrcR::Imm(y)) => OpR::Iadd3 { d, a: a1, b: SrcR::Imm(x.wrapping_add(y)), c: VRZ, neg_b: false },
                        (b1, SrcR::Reg(o)) => OpR::Iadd3 { d, a: a1, b: b1, c: o, neg_b: false },
                        (SrcR::Reg(r1), o) => OpR::Iadd3 { d, a: a1, b: o, c: r1, neg_b: false },
                        _ => return None,
                    };
                    Some((i, op))
                })
            }
            _ => None,
        };
        if let Some((i, op)) = fused {
            code[j].op = op;
            code[i] = VInstr { pred: None, op: OpR::Nop, target: None };
        }
    }
}

fn def_counts(code: &[VInstr], nvals: usize) -> (Vec<u32>, Vec<u32>, Vec<bool>) {
    let (mut defs, mut reads, mut wide) = (alloc::vec![0u32; nvals], alloc::vec![0u32; nvals], alloc::vec![false; nvals]);
    for vi in code {
        vi.op.regs(&mut |r: VReg, def, w| {
            if r != VRZ {
                let v = r.0 as usize;
                wide[v] |= w > 1 || r.1 > 0;
                if def { defs[v] += 1 } else { reads[v] += 1 }
            }
        });
    }
    (defs, reads, wide)
}

fn touches(vi: &VInstr, v: u32, want_def: bool) -> bool {
    let mut hit = false;
    vi.op.regs(&mut |r: VReg, def, _| hit |= r.0 == v && r != VRZ && def == want_def);
    hit
}

/// Pure fixed-latency ALU work, the same op on the same inputs, computed twice in one
/// block: the second becomes a copy of the first (copy propagation then removes it).
fn common_subexpressions(code: &mut [VInstr], nvals: usize, label_at: &BTreeMap<u32, usize>, precise: &mut BTreeSet<u32>) {
    let labels: BTreeSet<usize> = label_at.values().copied().collect();
    let (defs, _, wide) = def_counts(code, nvals);
    let dst = |op: &OpR<VReg>| -> Option<VReg> {
        let mut d = None;
        let mut n = 0;
        op.regs(&mut |r, def, _| {
            if def {
                d = Some(r);
                n += 1;
            }
        });
        if n == 1 { d } else { None }
    };
    let pure = |op: &OpR<VReg>| {
        matches!(
            op,
            OpR::Mov { .. }
                | OpR::Imad { .. }
                | OpR::Iadd3 { .. }
                | OpR::Lop3 { .. }
                | OpR::Shf { .. }
                | OpR::Fadd { .. }
                | OpR::Fmul { .. }
                | OpR::Ffma { .. }
                | OpR::Fmnmx { .. }
                | OpR::I2fp { .. }
                | OpR::Hadd2F32 { .. }
                | OpR::ImadHi { .. }
                | OpR::ImadWide { .. }
                | OpR::ImadWideCb { .. }
        )
    };
    let load = |op: &OpR<VReg>| matches!(op, OpR::Ldg { .. } | OpR::Lds { .. });
    let clobbers = |op: &OpR<VReg>| matches!(op, OpR::Stg { .. } | OpR::Sts { .. } | OpR::BarSync);
    for j in 0..code.len() {
        if !pure(&code[j].op) && !load(&code[j].op) {
            continue;
        }
        let Some(dj) = dst(&code[j].op) else { continue };
        let pair = |op: &OpR<VReg>| matches!(op, OpR::ImadWide { .. } | OpR::ImadWideCb { .. });
        if dj.1 != 0 || (wide[dj.0 as usize] && !pair(&code[j].op)) || defs[dj.0 as usize] != 1 {
            continue;
        }
        let mut i = j;
        while i > 0 && !labels.contains(&i) && !sched::pinned_op(&code[i - 1].op) {
            i -= 1;
            let ci = code[i];
            if clobbers(&ci.op) && load(&code[j].op) {
                break;
            }
            // Under the same predicate (a block has one), or computed for every lane when
            // the later one is too (a predicated value may be read where it did not run,
            // as an earlier iteration's).
            if ci.pred != code[j].pred || (!pure(&ci.op) && !load(&ci.op)) {
                continue;
            }
            let Some(di) = dst(&ci.op) else { continue };
            if di.1 != 0 || (wide[di.0 as usize] && !pair(&ci.op)) || defs[di.0 as usize] != 1 {
                continue;
            }
            // Same op once the destination is renamed, and no input written in between.
            let same = ci.op.map(|r: VReg| if r == di { dj } else { r }) == code[j].op;
            if !same {
                continue;
            }
            let mut inputs = Vec::new();
            code[j].op.regs(&mut |r, def, _| if !def && r != VRZ { inputs.push(r.0) });
            if (i + 1..j).any(|k| inputs.iter().any(|&v| touches(&code[k], v, true))) {
                continue;
            }
            // Both are made once, di first in the same block: every read of dj (only
            // where dj was made) reads di, so chains of repeated work go in one pass.
            // A `precise` (NoContraction) result keeps that on the survivor.
            if precise.contains(&dj.0) {
                precise.insert(di.0);
            }
            code[j] = VInstr { pred: None, op: OpR::Nop, target: None };
            for vi in code[j + 1..].iter_mut() {
                vi.op = vi.op.map(|r: VReg| if r.0 == dj.0 && r != VRZ { (di.0, r.1) } else { r });
            }
            break;
        }
    }
}

/// `t = f(...); MOV d, t` with `t` used only by the copy: `f` writes `d` directly
/// (an accumulator updated in a loop, a variable assigned a fresh value).
fn coalesce_moves(code: &mut [VInstr], nvals: usize, label_at: &BTreeMap<u32, usize>) {
    let labels: BTreeSet<usize> = label_at.values().copied().collect();
    let (defs, reads, wide) = def_counts(code, nvals);
    for m in 0..code.len() {
        let OpR::Mov { d, s: SrcR::Reg(t) } = code[m].op else { continue };
        if d == VRZ || t == VRZ || d.1 != 0 || t.1 != 0 || wide[d.0 as usize] || wide[t.0 as usize] {
            continue;
        }
        if defs[t.0 as usize] != 1 || reads[t.0 as usize] != 1 || d.0 == t.0 {
            continue;
        }
        // The def of t: in the same block, same predicate, its only result.
        let Some(k) = (0..m).rev().take_while(|&k| !labels.contains(&(k + 1)) || k + 1 > m).find(|&k| touches(&code[k], t.0, true))
        else {
            continue;
        };
        if (k + 1..=m).any(|x| labels.contains(&x)) || code[k].pred != code[m].pred || code[k].op.variable_latency() {
            continue;
        }
        let mut ndefs = 0;
        code[k].op.regs(&mut |_, def, _| ndefs += def as u32);
        if ndefs != 1 {
            continue;
        }
        // d must not be read or written between the def and the copy.
        if (k + 1..m).any(|x| touches(&code[x], d.0, true) || touches(&code[x], d.0, false)) {
            continue;
        }
        code[k].op = code[k].op.map(|r: VReg| if r == t { d } else { r });
        code[m] = VInstr { pred: None, op: OpR::Nop, target: None };
    }
}

/// Copy propagation: `MOV d, s` where `d` is written only there goes away and every
/// read of `d` reads `s` instead. Safe when `s` cannot change in between: `s` is written
/// once, before the copy, or (written more than once) not again before the read, with
/// no branch target in between. Dead copies become `Nop`.
fn copy_propagate(code: &mut [VInstr], nvals: usize, label_at: &BTreeMap<u32, usize>, loops: &[(usize, usize)]) {
    let mut defs = alloc::vec![0u32; nvals];
    let mut first_def = alloc::vec![usize::MAX; nvals];
    let mut wide = alloc::vec![false; nvals];
    for (i, vi) in code.iter().enumerate() {
        vi.op.regs(&mut |r: VReg, def, w| {
            if r != VRZ {
                if w > 1 || r.1 > 0 {
                    wide[r.0 as usize] = true;
                }
                if def {
                    defs[r.0 as usize] += 1;
                    first_def[r.0 as usize] = first_def[r.0 as usize].min(i);
                }
            }
        });
    }
    let labels: BTreeSet<usize> = label_at.values().copied().collect();
    for m in 0..code.len() {
        let OpR::Mov { d, s: SrcR::Reg(s) } = code[m].op else { continue };
        if d == VRZ || s == VRZ || d.1 != 0 || wide[d.0 as usize] || defs[d.0 as usize] != 1 || s.0 == d.0 {
            continue;
        }
        // A predicated copy keeps d's old value where it does not run: in a loop that is
        // an earlier iteration's s, which s itself no longer holds. (Outside loops the
        // lanes it skips never had a value of d to keep.)
        if code[m].pred.is_some() && loops.iter().any(|&(a, b)| a <= m && m <= b) {
            continue;
        }
        // Made once, before the copy, and not again by a loop around both: there the
        // copy's s is an earlier iteration's, which later reads must not see.
        let fs = first_def[s.0 as usize];
        let s_once = defs[s.0 as usize] == 1 && fs < m && !loops.iter().any(|&(a, b)| a <= fs && m <= b);
        // Every read of d, and whether s survives until it.
        let mut ok = true;
        let mut reads = Vec::new();
        for (i, vi) in code.iter().enumerate() {
            let mut reads_d = false;
            vi.op.regs(&mut |r: VReg, def, _| {
                if r.0 == d.0 && !def {
                    reads_d = true;
                }
            });
            if !reads_d {
                continue;
            }
            if i <= m {
                ok = false;
                break;
            }
            if !s_once {
                let clobbered = (m + 1..i).any(|k| {
                    let mut w = false;
                    code[k].op.regs(&mut |r: VReg, def, _| w |= def && r.0 == s.0);
                    w || labels.contains(&k)
                }) || labels.contains(&i);
                if clobbered {
                    ok = false;
                    break;
                }
            }
            reads.push(i);
        }
        if !ok {
            continue;
        }
        for i in reads {
            code[i].op = code[i].op.map(|r: VReg| if r == d { s } else { r });
        }
        code[m] = VInstr { pred: None, op: OpR::Nop, target: None };
        defs[d.0 as usize] = 0;
    }
}

/// Register and predicate allocation by linear scan over live ranges, with loops
/// keeping everything they name alive throughout. Multi-word values get an aligned run.
fn allocate(code: &[VInstr], widths: &[u8], loops: &[(usize, usize)]) -> Result<(Vec<Instr>, u32), Error> {
    const LIMIT: usize = 253;
    // Values written more than once (local variables, the division's running values):
    // a predicated write keeps the old value in the other lanes, so it reads it. So
    // does one written once in a loop and read where it may not have run this
    // iteration: under another predicate, before the write, or after the loop.
    let mut defs = alloc::vec![0u32; widths.len()];
    let mut def_at = alloc::vec![(usize::MAX, None); widths.len()];
    for (i, vi) in code.iter().enumerate() {
        vi.op.regs(&mut |r: VReg, def, _w| {
            if def && r != VRZ && r.1 == 0 {
                defs[r.0 as usize] += 1;
                def_at[r.0 as usize] = (i, vi.pred);
            }
        });
    }
    let mut carried = alloc::vec![false; widths.len()];
    for (i, vi) in code.iter().enumerate() {
        vi.op.regs(&mut |r: VReg, def, _w| {
            if def || r == VRZ {
                return;
            }
            let v = r.0 as usize;
            let (at, p) = def_at[v];
            if defs[v] != 1 || p.is_none() {
                return;
            }
            if let Some(&(s, e)) = loops.iter().filter(|&&(s, e)| s <= at && at <= e).min_by_key(|&&(s, e)| e - s) {
                carried[v] |= vi.pred != p || i <= at || i < s || i > e;
            }
        });
    }
    let mut refs: Vec<Ref> = Vec::new();
    let mut prefs: Vec<Ref> = Vec::new();
    for (i, vi) in code.iter().enumerate() {
        vi.op.regs(&mut |r: VReg, def, _w| {
            if r != VRZ {
                let v = r.0 as usize;
                let partial = def && vi.pred.is_some() && (defs[v] > 1 || carried[v]);
                refs.push((v, i, !def || partial));
            }
        });
        pred_refs(vi, i, &mut prefs);
    }
    let vr = ranges(widths.len(), &mut refs, loops);
    let (phys, high) = scan(&vr, &|v| widths[v] as usize, LIMIT, code.len())?;
    let pr = ranges(VP_USER_MAX as usize, &mut prefs, loops);
    let (pmap, _) = scan(&pr, &|_| 1, USER_PREDS as usize, code.len()).map_err(|_| Error::Shape("more than 4 conditions live at once"))?;

    let mut out = Vec::with_capacity(code.len() + 2);
    for vi in code {
        let mut op = vi.op.map(|r: VReg| if r == VRZ { sm86::RZ } else { phys[r.0 as usize] + r.1 });
        op = match op {
            OpR::Isetp { p, a, b, cmp, signed, acc } => {
                OpR::Isetp { p: phys_pred(&pmap, p), a, b, cmp, signed, acc: phys_pred(&pmap, acc) }
            }
            OpR::Fsetp { p, a, b, cmp } => OpR::Fsetp { p: phys_pred(&pmap, p), a, b, cmp },
            other => other,
        };
        let mut ins = Instr::new(op);
        if let Some((p, not)) = vi.pred {
            ins.pred = phys_pred(&pmap, p);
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
fn schedule(code: Vec<Instr>) -> Vec<Instr> {
    let mut code = crate::sched::schedule(crate::sched::reorder(code));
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
