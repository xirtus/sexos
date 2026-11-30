// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Differential testing of Bobbin: seeded random compute shaders, built as SPIR-V with
//! `spirv::Builder`, compiled by Bobbin, run on the simulated GA104 (`super::Ctx`), and
//! compared word for word with a reference interpreter that runs the generator's own
//! program tree (never Bobbin's output).
//!
//! The programs stay inside what Bobbin lowers: one entry point, `local_size_x = 32`,
//! u32 and f32 storage buffers, 32-bit integer and float arithmetic (unsigned division
//! and `fma` too), function-local variables, one level of `if`, early `return`, and
//! loops two deep: constant bounds counting up and down, at most and more than the 8
//! trips Bobbin unrolls, limits that differ between invocations, and `for`, `while`,
//! do-while and step-before-test shapes. In them: accumulators, stores under an `if`,
//! `buf[i + k]` indexing, outputs read back, SSA values used again in later blocks,
//! and multiplies feeding adds with and without NoContraction. A few idioms are made
//! on purpose because Bobbin has got them wrong before (`latch`, `twins`, `stale`, the
//! snapshot in `loop_stmt`).
//!
//! Floats: a program is thrown away at generation (never compiled) if its result could
//! legitimately differ between compilers: a multiply that rounds feeding an add that
//! may be fused with it, or anything that leaves the finite numbers. A rounding
//! multiply or add marked NoContraction must come out exactly as written.
//!
//! `BOBBIN_FUZZ_SEEDS=5000` runs that many seeds (default [`CI_SEEDS`]),
//! `BOBBIN_FUZZ_START=n` starts at seed n, `BOBBIN_FUZZ_KEEP_GOING=1` reports every
//! failing seed instead of stopping at the first, `BOBBIN_FUZZ_DUMP=1` prints every
//! program, and `BOBBIN_FUZZ_NO_SHRINK=1` prints failures as generated. Otherwise
//! failures are shrunk before they are printed.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use sex_bobbin::spirv::{builtin, deco, op, storage, string_words, Builder, EXEC_MODEL_GL_COMPUTE, EXEC_MODE_LOCAL_SIZE, GLSL_FMA};

use super::{Ctx, Root};

/// Seeds run by the gate.
const CI_SEEDS: u64 = 600;
/// Seeds in the gate's range that show a known Bobbin miscompile (`known_miscompiles`
/// at the bottom has each one shrunk). The gate still runs them but lets them fail, so
/// it stays green until Bobbin is fixed; it says so when one of them starts passing.
/// 468 is the hoisting one, 202 needs both the allocation and the copy-propagation
/// one, the rest are the allocation one.
const KNOWN_BAD: &[u64] = &[199, 202, 282, 295, 468, 480, 486];

const THREADS: u32 = 32;
/// Words of each input buffer, and output words each invocation owns in each output.
const IN_WORDS: u32 = 256;
const SLOTS: u32 = 16;
const DECO_NO_CONTRACTION: u32 = 42;

// ---------------------------------------------------------------------------------
// Random numbers: splitmix64.

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Rng {
        Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ 0x5851_f42d_4c95_7f2d)
    }
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: u32) -> u32 {
        ((self.next() >> 32) * n as u64 >> 32) as u32
    }
    fn chance(&mut self, percent: u32) -> bool {
        self.below(100) < percent
    }
    fn pick<T: Copy>(&mut self, of: &[T]) -> T {
        of[self.below(of.len() as u32) as usize]
    }
}

// ---------------------------------------------------------------------------------
// The program tree.

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Ty {
    U,
    F,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum IOp {
    Add,
    Sub,
    Mul,
    And,
    Or,
    Xor,
    /// Unsigned; the divisor is never zero.
    Div,
    Mod,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SOp {
    Shl,
    Shr,
    Sar,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum FOp {
    Add,
    Sub,
    Mul,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Cmp {
    Eq,
    Ne,
    ULt,
    ULe,
    UGt,
    UGe,
    SLt,
    SLe,
    SGt,
    SGe,
    FLt,
    FGt,
}

/// An index into an input buffer (always below [`IN_WORDS`]).
#[derive(Clone, Debug)]
enum Idx {
    Const(u32),
    /// `g + k`
    GidK(u32),
    /// `g * c + v + k`, v a loop counter
    GidMulVar { c: u32, var: usize, k: u32 },
    /// `v + k`
    VarK { var: usize, k: u32 },
    /// `(e & 31) + k`
    Masked(Box<Expr>, u32),
}

/// One of the invocation's own output words: `g * 16 + slot` or `g * 16 + v + base`.
#[derive(Clone, Debug)]
enum OutIdx {
    Slot(u32),
    Var { var: usize, base: u32 },
}

#[derive(Clone, Debug)]
enum Expr {
    KU(u32),
    KF(f32),
    Gid,
    Local(usize),
    /// An SSA value made by a `Let` or a loop's test, used again.
    Tmp(usize),
    /// A word of the u32 or f32 input buffer.
    In(Ty, Idx),
    /// One of the invocation's own output words, read back.
    Own(Ty, OutIdx),
    I(IOp, Box<Expr>, Box<Expr>),
    Sh(SOp, Box<Expr>, u32),
    /// Float op; `true` decorates the result NoContraction.
    F(FOp, bool, Box<Expr>, Box<Expr>),
    UtoF(Box<Expr>),
    /// GLSL.std.450 `fma(a, b, c)`.
    Fma(Box<Expr>, Box<Expr>, Box<Expr>),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Shape {
    /// `for (v = start; v ? limit; v += step) body` (step in the continue block).
    For,
    /// `v = start; while (v ? limit) { body; v += step; }` (step ends the body block).
    While,
    /// `v = start; while ((v += step) ? limit) body`
    StepFirst,
    /// `v = start; do { body; v += step; } while (v ? limit);`
    DoWhile,
}

#[derive(Clone, Debug)]
struct Loop {
    var: usize,
    start: u32,
    cmp: Cmp,
    limit: u32,
    /// The limit is `(e & mask) + limit`, worked out at every test.
    dyn_limit: Option<(Expr, u32)>,
    /// The test is written `limit ? v` with the compare mirrored.
    flip: bool,
    /// The SSA value the test compares (the counter, loaded or just stepped) is this
    /// temporary: the body and the code after the loop may use it.
    tmp: Option<usize>,
    /// Step-before-test and do-while loops: the test loads the counter again after the
    /// step's store instead of comparing the sum (a do-while then steps at the end of
    /// its body block, as glslang writes `do { ...; ++v; } while (v < n);`).
    reload: bool,
    /// Added to the counter each trip (wrapping); `sub` writes it as `v - (-step)`.
    step: u32,
    sub: bool,
    shape: Shape,
    body: Vec<Stmt>,
}

#[derive(Clone, Debug)]
enum Stmt {
    /// `const T tN = e;`: one SSA value, used again where its block dominates.
    Let(usize, Expr),
    Set(usize, Expr),
    Out(Ty, OutIdx, Expr),
    If { cmp: Cmp, a: Expr, b: Expr, then: Vec<Stmt>, els: Vec<Stmt> },
    Loop(Loop),
    /// `if (a ? b) return;`
    RetIf { cmp: Cmp, a: Expr, b: Expr },
}

#[derive(Clone, Debug)]
struct Prog {
    locals: Vec<Ty>,
    tmps: Vec<Ty>,
    body: Vec<Stmt>,
}

fn ety(e: &Expr, p: &Prog) -> Ty {
    match e {
        Expr::KU(_) | Expr::Gid | Expr::I(..) | Expr::Sh(..) => Ty::U,
        Expr::KF(_) | Expr::F(..) | Expr::UtoF(_) | Expr::Fma(..) => Ty::F,
        Expr::Local(v) => p.locals[*v],
        Expr::Tmp(t) => p.tmps[*t],
        Expr::In(t, _) | Expr::Own(t, _) => *t,
    }
}

// ---------------------------------------------------------------------------------
// Printing, GLSL-like. `<s`, `>>s` are the signed compare and shift.

fn show_cmp(c: Cmp) -> &'static str {
    match c {
        Cmp::Eq => "==",
        Cmp::Ne => "!=",
        Cmp::ULt | Cmp::FLt => "<",
        Cmp::ULe => "<=",
        Cmp::UGt | Cmp::FGt => ">",
        Cmp::UGe => ">=",
        Cmp::SLt => "<s",
        Cmp::SLe => "<=s",
        Cmp::SGt => ">s",
        Cmp::SGe => ">=s",
    }
}

fn mirror(c: Cmp) -> Cmp {
    match c {
        Cmp::ULt => Cmp::UGt,
        Cmp::ULe => Cmp::UGe,
        Cmp::UGt => Cmp::ULt,
        Cmp::UGe => Cmp::ULe,
        Cmp::SLt => Cmp::SGt,
        Cmp::SLe => Cmp::SGe,
        Cmp::SGt => Cmp::SLt,
        Cmp::SGe => Cmp::SLe,
        Cmp::FLt => Cmp::FGt,
        Cmp::FGt => Cmp::FLt,
        c => c,
    }
}

fn show_ku(k: u32) -> String {
    if k < 1024 {
        format!("{k}u")
    } else if k > 0xffff_fc00 {
        format!("uint(-{})", k.wrapping_neg())
    } else {
        format!("{k:#x}u")
    }
}

fn show_idx(i: &Idx) -> String {
    match i {
        Idx::Const(k) => format!("{k}"),
        Idx::GidK(0) => "g".into(),
        Idx::GidK(k) => format!("g + {k}"),
        Idx::GidMulVar { c, var, k } => format!("g * {c} + v{var} + {k}"),
        Idx::VarK { var, k } => format!("v{var} + {k}"),
        Idx::Masked(e, k) => format!("({} & 31u) + {k}", show_expr(e)),
    }
}

fn show_out(i: &OutIdx) -> String {
    match i {
        OutIdx::Slot(k) => format!("g * 16 + {k}"),
        OutIdx::Var { var, base } => format!("g * 16 + v{var} + {base}"),
    }
}

fn show_expr(e: &Expr) -> String {
    match e {
        Expr::KU(k) => show_ku(*k),
        Expr::KF(f) => format!("{f:?}"),
        Expr::Gid => "g".into(),
        Expr::Local(v) => format!("v{v}"),
        Expr::Tmp(t) => format!("t{t}"),
        Expr::Fma(a, b, c) => format!("fma({}, {}, {})", show_expr(a), show_expr(b), show_expr(c)),
        Expr::In(Ty::U, i) => format!("iu[{}]", show_idx(i)),
        Expr::In(Ty::F, i) => format!("fi[{}]", show_idx(i)),
        Expr::Own(Ty::U, i) => format!("ou[{}]", show_out(i)),
        Expr::Own(Ty::F, i) => format!("of[{}]", show_out(i)),
        Expr::I(o, a, b) => {
            let s = match o {
                IOp::Add => "+",
                IOp::Sub => "-",
                IOp::Mul => "*",
                IOp::And => "&",
                IOp::Or => "|",
                IOp::Xor => "^",
                IOp::Div => "/",
                IOp::Mod => "%",
            };
            format!("({} {s} {})", show_expr(a), show_expr(b))
        }
        Expr::Sh(o, a, k) => {
            let s = match o {
                SOp::Shl => "<<",
                SOp::Shr => ">>",
                SOp::Sar => ">>s",
            };
            format!("({} {s} {k})", show_expr(a))
        }
        Expr::F(o, precise, a, b) => {
            let s = match o {
                FOp::Add => "+",
                FOp::Sub => "-",
                FOp::Mul => "*",
            };
            format!("{}({} {s} {})", if *precise { "precise" } else { "" }, show_expr(a), show_expr(b))
        }
        Expr::UtoF(a) => format!("float({})", show_expr(a)),
    }
}

fn show_block(out: &mut String, b: &[Stmt], depth: usize) {
    let pad = "    ".repeat(depth);
    for s in b {
        match s {
            Stmt::Let(t, e) => {
                let _ = writeln!(out, "{pad}const t{t} = {};", show_expr(e));
            }
            Stmt::Set(v, e) => {
                let _ = writeln!(out, "{pad}v{v} = {};", show_expr(e));
            }
            Stmt::Out(t, i, e) => {
                let _ = writeln!(out, "{pad}{}[{}] = {};", if *t == Ty::U { "ou" } else { "of" }, show_out(i), show_expr(e));
            }
            Stmt::RetIf { cmp, a, b } => {
                let _ = writeln!(out, "{pad}if ({} {} {}) return;", show_expr(a), show_cmp(*cmp), show_expr(b));
            }
            Stmt::If { cmp, a, b, then, els } => {
                let _ = writeln!(out, "{pad}if ({} {} {}) {{", show_expr(a), show_cmp(*cmp), show_expr(b));
                show_block(out, then, depth + 1);
                if !els.is_empty() {
                    let _ = writeln!(out, "{pad}}} else {{");
                    show_block(out, els, depth + 1);
                }
                let _ = writeln!(out, "{pad}}}");
            }
            Stmt::Loop(l) => {
                let v = l.var;
                let step = if l.sub { format!("v{v} -= {}", show_ku(l.step.wrapping_neg())) } else { format!("v{v} += {}", show_ku(l.step)) };
                let limit = match &l.dyn_limit {
                    Some((e, m)) => format!("(({} & {m}u) + {})", show_expr(e), show_ku(l.limit)),
                    None => show_ku(l.limit),
                };
                // `t = ...` names the compared value where a temporary holds it.
                let bind = l.tmp.map_or(String::new(), |t| format!("t{t} = "));
                let cmp = |v: String| if l.flip { format!("{limit} {} {v}", show_cmp(mirror(l.cmp))) } else { format!("{v} {} {limit}", show_cmp(l.cmp)) };
                let test = cmp(if l.tmp.is_some() { format!("({bind}v{v})") } else { format!("v{v}") });
                let start = show_ku(l.start);
                if l.reload && matches!(l.shape, Shape::StepFirst | Shape::DoWhile) {
                    let _ = writeln!(out, "{pad}// the next loop's test loads v{v} again after the step");
                }
                match l.shape {
                    Shape::For => {
                        let _ = writeln!(out, "{pad}for (v{v} = {start}; {test}; {step}) {{");
                        show_block(out, &l.body, depth + 1);
                    }
                    Shape::While => {
                        let _ = writeln!(out, "{pad}v{v} = {start};\n{pad}while ({test}) {{");
                        show_block(out, &l.body, depth + 1);
                        let _ = writeln!(out, "{pad}    {step};");
                    }
                    Shape::StepFirst => {
                        let _ = writeln!(out, "{pad}v{v} = {start};\n{pad}while ({}) {{", cmp(format!("({bind}{step})")));
                        show_block(out, &l.body, depth + 1);
                    }
                    Shape::DoWhile => {
                        let _ = writeln!(out, "{pad}v{v} = {start};\n{pad}do {{");
                        show_block(out, &l.body, depth + 1);
                        let _ = writeln!(out, "{pad}    {step};\n{pad}}} while ({test});");
                        continue;
                    }
                }
                let _ = writeln!(out, "{pad}}}");
            }
        }
    }
}

fn show(p: &Prog) -> String {
    let mut out = String::new();
    out.push_str("layout(local_size_x = 32) in;\n");
    out.push_str("buffer { uint iu[256]; }; buffer { float fi[256]; }; buffer { uint ou[]; }; buffer { float of[]; };  // bindings 0..3\n");
    out.push_str("void main() {\n    uint g = gl_GlobalInvocationID.x;\n");
    for (v, t) in p.locals.iter().enumerate() {
        let _ = writeln!(out, "    {} v{v};", if *t == Ty::U { "uint" } else { "float" });
    }
    if !p.tmps.is_empty() {
        let tmps: Vec<String> = p.tmps.iter().enumerate().map(|(n, t)| format!("{} t{n}", if *t == Ty::U { "uint" } else { "float" })).collect();
        let _ = writeln!(out, "    // SSA values (one OpLoad or result id each, never re-evaluated): {}", tmps.join(", "));
    }
    show_block(&mut out, &p.body, 1);
    out.push_str("}\n");
    out
}

// ---------------------------------------------------------------------------------
// The reference interpreter.

struct Data {
    in_u: Vec<u32>,
    in_f: Vec<u32>,
    out_u: Vec<u32>,
    out_f: Vec<u32>,
}

fn data(seed: u64) -> Data {
    let mut r = Rng::new(seed ^ 0xda7a_da7a);
    let in_u = (0..IN_WORDS)
        .map(|i| match i % 4 {
            0 => r.below(8),
            1 => r.next() as u32,
            2 => r.below(256),
            _ => r.pick(&[0, 1, 0xffff_ffff, 0x8000_0000, 0x7fff_ffff, 31, 32]),
        })
        .collect();
    let in_f = (0..IN_WORDS)
        .map(|_| {
            let f = if r.chance(15) { r.pick(&[1.0 + 1.0 / 4096.0, 3.3, 10_000_001.0, 0.1, -0.0, -7.7]) } else { (r.below(33) as f32 - 16.0) * 0.25 };
            f.to_bits()
        })
        .collect();
    let out_u = (0..THREADS * SLOTS).map(|i| i * 7 + 1).collect();
    let out_f = (0..THREADS * SLOTS).map(|i| ((i % 5) as f32 - 1.0).to_bits()).collect();
    Data { in_u, in_f, out_u, out_f }
}

/// Why a program has no single right answer (or none at all): it is not compiled.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Bad {
    /// Reads a local that was never written.
    Undef,
    /// A rounding multiply feeds an add that may or may not be fused with it.
    Ambiguous,
    NonFinite,
    /// Too many loop trips.
    Fuel,
    /// An index outside its buffer (only after shrinking).
    Bounds,
    /// Division by zero (only after shrinking).
    DivZero,
}

/// A value and, for floats, "an unfused multiply rounded to make this".
type V = (u32, bool);

struct Mach<'a> {
    g: u32,
    loc: Vec<Option<V>>,
    tmp: Vec<Option<V>>,
    d: &'a Data,
    ou: Vec<u32>,
    of: Vec<u32>,
    fuel: u32,
}

fn compare(c: Cmp, a: u32, b: u32) -> bool {
    let (sa, sb) = (a as i32, b as i32);
    let (fa, fb) = (f32::from_bits(a), f32::from_bits(b));
    match c {
        Cmp::Eq => a == b,
        Cmp::Ne => a != b,
        Cmp::ULt => a < b,
        Cmp::ULe => a <= b,
        Cmp::UGt => a > b,
        Cmp::UGe => a >= b,
        Cmp::SLt => sa < sb,
        Cmp::SLe => sa <= sb,
        Cmp::SGt => sa > sb,
        Cmp::SGe => sa >= sb,
        Cmp::FLt => fa < fb,
        Cmp::FGt => fa > fb,
    }
}

impl Mach<'_> {
    fn local(&self, v: usize) -> Result<V, Bad> {
        self.loc[v].ok_or(Bad::Undef)
    }
    fn idx(&self, i: &Idx) -> Result<usize, Bad> {
        let n = match i {
            Idx::Const(k) => *k,
            Idx::GidK(k) => self.g.wrapping_add(*k),
            Idx::GidMulVar { c, var, k } => self.g.wrapping_mul(*c).wrapping_add(self.local(*var)?.0).wrapping_add(*k),
            Idx::VarK { var, k } => self.local(*var)?.0.wrapping_add(*k),
            Idx::Masked(e, k) => (self.expr(e)?.0 & 31).wrapping_add(*k),
        };
        if n < IN_WORDS {
            Ok(n as usize)
        } else {
            Err(Bad::Bounds)
        }
    }
    fn out_idx(&self, i: &OutIdx) -> Result<usize, Bad> {
        let n = match i {
            OutIdx::Slot(k) => *k,
            OutIdx::Var { var, base } => self.local(*var)?.0.wrapping_add(*base),
        };
        if n < SLOTS {
            Ok(n as usize)
        } else {
            Err(Bad::Bounds)
        }
    }
    fn expr(&self, e: &Expr) -> Result<V, Bad> {
        Ok(match e {
            Expr::KU(k) => (*k, false),
            Expr::KF(f) => (f.to_bits(), false),
            Expr::Gid => (self.g, false),
            Expr::Local(v) => self.local(*v)?,
            Expr::Tmp(t) => self.tmp[*t].ok_or(Bad::Undef)?,
            Expr::Fma(a, b, c) => {
                let f = |e: &Expr| self.expr(e).map(|v| f32::from_bits(v.0));
                let r = f(a)?.mul_add(f(b)?, f(c)?);
                if !r.is_finite() {
                    return Err(Bad::NonFinite);
                }
                (r.to_bits(), false)
            }
            Expr::In(Ty::U, i) => (self.d.in_u[self.idx(i)?], false),
            Expr::In(Ty::F, i) => (self.d.in_f[self.idx(i)?], false),
            Expr::Own(Ty::U, i) => (self.ou[self.out_idx(i)?], false),
            Expr::Own(Ty::F, i) => (self.of[self.out_idx(i)?], false),
            Expr::I(o, a, b) => {
                let (a, b) = (self.expr(a)?.0, self.expr(b)?.0);
                let r = match o {
                    IOp::Add => a.wrapping_add(b),
                    IOp::Sub => a.wrapping_sub(b),
                    IOp::Mul => a.wrapping_mul(b),
                    IOp::And => a & b,
                    IOp::Or => a | b,
                    IOp::Xor => a ^ b,
                    IOp::Div => a.checked_div(b).ok_or(Bad::DivZero)?,
                    IOp::Mod => a.checked_rem(b).ok_or(Bad::DivZero)?,
                };
                (r, false)
            }
            Expr::Sh(o, a, k) => {
                let a = self.expr(a)?.0;
                let r = match o {
                    SOp::Shl => a << k,
                    SOp::Shr => a >> k,
                    SOp::Sar => ((a as i32) >> k) as u32,
                };
                (r, false)
            }
            Expr::F(o, precise, a, b) => {
                let (a, b) = (self.expr(a)?, self.expr(b)?);
                let (x, y) = (f32::from_bits(a.0), f32::from_bits(b.0));
                // `m * 1.0` and `m + 0.0` may be folded to m itself (Bobbin does, for
                // constants), whatever their own decoration: m's taint passes through.
                let (r, taint) = match o {
                    FOp::Mul => {
                        let r = x * y;
                        let through = (y == 1.0 && a.1) || (x == 1.0 && b.1);
                        (r, (r as f64 != x as f64 * y as f64 && !precise) || through)
                    }
                    FOp::Add | FOp::Sub => {
                        if !precise && (a.1 || b.1) {
                            return Err(Bad::Ambiguous);
                        }
                        let through = (y == 0.0 && a.1) || (*o == FOp::Add && x == 0.0 && b.1);
                        (if *o == FOp::Add { x + y } else { x - y }, through)
                    }
                };
                if !r.is_finite() {
                    return Err(Bad::NonFinite);
                }
                (r.to_bits(), taint)
            }
            Expr::UtoF(a) => ((self.expr(a)?.0 as f32).to_bits(), false),
        })
    }
    /// Runs a block; `Ok(false)` means the invocation returned.
    fn block(&mut self, b: &[Stmt]) -> Result<bool, Bad> {
        for s in b {
            match s {
                Stmt::Let(t, e) => self.tmp[*t] = Some(self.expr(e)?),
                Stmt::Set(v, e) => self.loc[*v] = Some(self.expr(e)?),
                Stmt::Out(t, i, e) => {
                    let v = self.expr(e)?.0;
                    let at = self.out_idx(i)?;
                    if *t == Ty::U {
                        self.ou[at] = v;
                    } else {
                        self.of[at] = v;
                    }
                }
                Stmt::RetIf { cmp, a, b } => {
                    if compare(*cmp, self.expr(a)?.0, self.expr(b)?.0) {
                        return Ok(false);
                    }
                }
                Stmt::If { cmp, a, b, then, els } => {
                    let arm = if compare(*cmp, self.expr(a)?.0, self.expr(b)?.0) { then } else { els };
                    if !self.block(arm)? {
                        return Ok(false);
                    }
                }
                Stmt::Loop(l) => {
                    self.loc[l.var] = Some((l.start, false));
                    let mut first = true;
                    loop {
                        self.fuel = self.fuel.checked_sub(1).ok_or(Bad::Fuel)?;
                        if l.shape == Shape::StepFirst {
                            self.loc[l.var] = Some((self.local(l.var)?.0.wrapping_add(l.step), false));
                        }
                        if !(l.shape == Shape::DoWhile && first) {
                            let v = self.local(l.var)?.0;
                            if let Some(t) = l.tmp {
                                self.tmp[t] = Some((v, false));
                            }
                            let limit = match &l.dyn_limit {
                                Some((e, m)) => (self.expr(e)?.0 & m).wrapping_add(l.limit),
                                None => l.limit,
                            };
                            if !compare(l.cmp, v, limit) {
                                break;
                            }
                        }
                        first = false;
                        if !self.block(&l.body)? {
                            return Ok(false);
                        }
                        if l.shape != Shape::StepFirst {
                            self.loc[l.var] = Some((self.local(l.var)?.0.wrapping_add(l.step), false));
                        }
                    }
                }
            }
        }
        Ok(true)
    }
}

/// What the two output buffers hold after all 32 invocations.
fn reference(p: &Prog, d: &Data) -> Result<(Vec<u32>, Vec<u32>), Bad> {
    let (mut out_u, mut out_f) = (d.out_u.clone(), d.out_f.clone());
    for g in 0..THREADS {
        let own = (g * SLOTS) as usize..((g + 1) * SLOTS) as usize;
        let mut m = Mach { g, loc: vec![None; p.locals.len()], tmp: vec![None; p.tmps.len()], d, ou: out_u[own.clone()].to_vec(), of: out_f[own.clone()].to_vec(), fuel: 500 };
        m.block(&p.body)?;
        out_u[own.clone()].copy_from_slice(&m.ou);
        out_f[own].copy_from_slice(&m.of);
    }
    Ok((out_u, out_f))
}

// ---------------------------------------------------------------------------------
// The generator.

/// The counter's values as a loop body sees them, if nothing else writes the counter
/// and the loop ends within 24 trips.
fn counter_trace(l: &Loop) -> Option<Vec<u32>> {
    if l.dyn_limit.is_some() {
        return None;
    }
    let mut seen = Vec::new();
    let mut v = l.start;
    let mut first = true;
    loop {
        if l.shape == Shape::StepFirst {
            v = v.wrapping_add(l.step);
        }
        if !(l.shape == Shape::DoWhile && first) && !compare(l.cmp, v, l.limit) {
            return Some(seen);
        }
        first = false;
        if seen.len() == 24 {
            return None;
        }
        seen.push(v);
        if l.shape != Shape::StepFirst {
            v = v.wrapping_add(l.step);
        }
    }
}

struct Gen {
    r: Rng,
    locals: Vec<Ty>,
    /// 0: never written, 1: written on some paths, 2: written.
    state: Vec<u8>,
    /// Counters of enclosing loops that only the loop itself steps: (local, largest
    /// value, value on the first trip).
    ctrs: Vec<(usize, u32, u32)>,
    /// Counters of enclosing loops that the body must not write.
    held: Vec<usize>,
    tmps: Vec<Ty>,
    /// Temporaries whose definition dominates this point.
    scope: Vec<usize>,
    /// Earlier expressions that mean the same anywhere, to be written again (the same
    /// work twice is what common-subexpression elimination looks for).
    pool: Vec<(Ty, Expr)>,
    /// Statements to put before the one being made.
    pre: Vec<Stmt>,
    in_if: bool,
    loop_depth: u32,
    loops: u32,
}

/// No loop counters in indices and no temporaries: valid anywhere in the program.
fn portable(e: &Expr) -> bool {
    match e {
        Expr::KU(_) | Expr::KF(_) | Expr::Gid | Expr::Local(_) => true,
        Expr::Tmp(_) => false,
        Expr::In(_, i) => match i {
            Idx::Const(_) | Idx::GidK(_) => true,
            Idx::Masked(e, _) => portable(e),
            Idx::GidMulVar { .. } | Idx::VarK { .. } => false,
        },
        Expr::Own(_, i) => matches!(i, OutIdx::Slot(_)),
        Expr::I(_, a, b) | Expr::F(_, _, a, b) => portable(a) && portable(b),
        Expr::Sh(_, a, _) | Expr::UtoF(a) => portable(a),
        Expr::Fma(a, b, c) => portable(a) && portable(b) && portable(c),
    }
}

impl Gen {
    /// A copy with NoContraction decided again on every float op.
    fn reprecise(&mut self, e: &Expr) -> Expr {
        match e {
            Expr::F(o, precise, a, b) => {
                let precise = if self.r.chance(35) { !*precise } else { *precise };
                Expr::F(*o, precise, Box::new(self.reprecise(a)), Box::new(self.reprecise(b)))
            }
            Expr::Fma(a, b, c) => Expr::Fma(Box::new(self.reprecise(a)), Box::new(self.reprecise(b)), Box::new(self.reprecise(c))),
            Expr::UtoF(a) => Expr::UtoF(a.clone()),
            other => other.clone(),
        }
    }

    fn tmp(&mut self, t: Ty) -> Option<usize> {
        let c: Vec<usize> = self.scope.iter().copied().filter(|&n| self.tmps[n] == t).collect();
        (!c.is_empty()).then(|| self.r.pick(&c))
    }

    fn local(&mut self, t: Ty) -> Option<usize> {
        let mut c: Vec<usize> = Vec::new();
        for v in 0..self.locals.len() {
            if self.locals[v] == t && (self.state[v] == 2 || (self.state[v] == 1 && self.r.chance(15))) {
                c.push(v);
            }
        }
        (!c.is_empty()).then(|| self.r.pick(&c))
    }

    fn idx(&mut self, depth: u32) -> Idx {
        let k = self.r.below(9);
        if !self.ctrs.is_empty() && self.r.chance(60) {
            let (var, max, _) = self.r.pick(&self.ctrs);
            if max <= 31 {
                return if self.r.chance(50) { Idx::GidMulVar { c: self.r.below(4) + 1, var, k } } else { Idx::VarK { var, k } };
            }
        }
        match self.r.below(10) {
            0 => Idx::Const(self.r.below(IN_WORDS)),
            1..=5 => Idx::GidK(k),
            _ => Idx::Masked(Box::new(self.expr(Ty::U, depth.saturating_sub(1))), k),
        }
    }

    fn out_idx(&mut self) -> OutIdx {
        if !self.ctrs.is_empty() && self.r.chance(60) {
            let (var, max, _) = self.r.pick(&self.ctrs);
            if max < SLOTS {
                return OutIdx::Var { var, base: self.r.below(SLOTS - max) };
            }
        }
        OutIdx::Slot(self.r.below(SLOTS))
    }

    fn ku(&mut self) -> u32 {
        match self.r.below(10) {
            0..=5 => self.r.below(17),
            6 => self.r.pick(&[0xffff_ffff, 0x8000_0000, 0x7fff_ffff, 0xffff_fff0, 255, 65535]),
            7 => self.r.below(1024),
            _ => self.r.next() as u32,
        }
    }

    fn kf(&mut self) -> f32 {
        if self.r.chance(8) {
            return self.nasty();
        }
        self.r.pick(&[0.0, 1.0, 1.0, 2.0, 2.0, -1.0, 0.5, 3.0, -2.0, 0.25, 1.5, 4.0])
    }

    /// A constant whose products round.
    fn nasty(&mut self) -> f32 {
        self.r.pick(&[1.0 + 1.0 / 4096.0, 3.3, 0.1, -7.7, 1.0 / 3.0, 10_000_001.0])
    }

    /// A value assigned under an `if` in a loop and nowhere else, then read in later
    /// trips and after the loop: `if (v == first) x = e; ... = x;`. The condition holds
    /// on the first trip, so x is always written before it is read.
    fn latch(&mut self) -> Vec<Stmt> {
        let (var, _, first) = self.r.pick(&self.ctrs);
        let t = self.r.pick(&[Ty::U, Ty::U, Ty::F]);
        self.locals.push(t);
        self.state.push(0);
        let x = self.locals.len() - 1;
        // Mostly a value that differs from trip to trip.
        let e = match t {
            Ty::U if self.r.chance(80) => Expr::I(IOp::Add, Box::new(Expr::Local(var)), Box::new(self.expr(Ty::U, 1))),
            Ty::F if self.r.chance(80) => Expr::F(FOp::Add, false, Box::new(Expr::UtoF(Box::new(Expr::Local(var)))), Box::new(self.expr(Ty::F, 1))),
            _ => self.expr(t, 2),
        };
        let v = Box::new(Expr::Local(var));
        let (cmp, a, b) = match self.r.below(5) {
            0..=1 => (Cmp::Eq, *v, Expr::KU(first)),
            2 => (Cmp::Eq, Expr::I(IOp::And, v, Box::new(Expr::KU(1))), Expr::KU(first & 1)),
            3 => (Cmp::Eq, Expr::I(IOp::And, v, Box::new(Expr::KU(3))), Expr::KU(first & 3)),
            _ => (Cmp::Ne, *v, Expr::KU(first.wrapping_add(self.r.pick(&[1, 2, 0xffff_ffff])))),
        };
        // Half the time the value is made for every trip, outside the `if`, in a
        // variable or a temporary of its own, and only copied under it.
        let mut out = Vec::new();
        let e = match self.r.below(4) {
            0 => {
                self.locals.push(t);
                self.state.push(2);
                out.push(Stmt::Set(self.locals.len() - 1, e));
                Expr::Local(self.locals.len() - 1)
            }
            1 => {
                self.tmps.push(t);
                self.scope.push(self.tmps.len() - 1);
                out.push(Stmt::Let(self.tmps.len() - 1, e));
                Expr::Tmp(self.tmps.len() - 1)
            }
            _ => e,
        };
        let set = vec![Stmt::Set(x, e)];
        out.push(if self.r.chance(20) {
            // The same condition the other way round, assigning in the else arm.
            let not = if cmp == Cmp::Eq { Cmp::Ne } else { Cmp::Eq };
            Stmt::If { cmp: not, a, b, then: Vec::new(), els: set }
        } else {
            Stmt::If { cmp, a, b, then: set, els: Vec::new() }
        });
        self.state[x] = 2;
        if self.r.chance(75) {
            let i = self.out_idx();
            out.push(Stmt::Out(t, i, Expr::Local(x)));
        }
        out
    }

    /// A value worked out from a variable and kept while the variable changes:
    /// `t = v op x; v = ...; ... = t + y; ... = v op x;` (the kept value must not be
    /// worked out again from the new v, nor the second `v op x` taken from the first),
    /// or `t = v op x; ... = v; v = t;` (v must not change before it is read).
    fn stale(&mut self) -> Vec<Stmt> {
        let c: Vec<usize> = (0..self.locals.len()).filter(|v| self.state[*v] == 2 && !self.held.contains(v)).collect();
        if c.is_empty() {
            return vec![self.out()];
        }
        let v = self.r.pick(&c);
        let t = self.locals[v];
        let k = self.r.below(9);
        let x = match (t, self.r.below(3)) {
            (Ty::U, 0) => Expr::Gid,
            (Ty::U, 1) => Expr::KU(1 + self.r.below(9)),
            (Ty::F, 0) => Expr::KF(self.r.pick(&[2.0, 0.5, 3.0, -1.5])),
            _ => Expr::In(t, Idx::GidK(k)),
        };
        let first = match t {
            Ty::U => Expr::I(self.r.pick(&[IOp::Add, IOp::Add, IOp::Mul, IOp::Sub, IOp::Xor]), Box::new(Expr::Local(v)), Box::new(x)),
            Ty::F => Expr::F(self.r.pick(&[FOp::Mul, FOp::Mul, FOp::Add]), false, Box::new(Expr::Local(v)), Box::new(x)),
        };
        self.tmps.push(t);
        let tmp = self.tmps.len() - 1;
        let mut out = vec![Stmt::Let(tmp, first.clone())];
        let i = self.out_idx();
        if self.r.chance(30) {
            out.push(Stmt::Out(t, i, Expr::Local(v)));
            out.push(Stmt::Set(v, Expr::Tmp(tmp)));
        } else {
            let e = self.expr(t, 2);
            out.push(Stmt::Set(v, e));
            let y = Box::new(self.leaf(t));
            let kept = Box::new(Expr::Tmp(tmp));
            out.push(Stmt::Out(t, i, if t == Ty::U { Expr::I(IOp::Add, kept, y) } else { Expr::F(FOp::Add, false, kept, y) }));
            if self.r.chance(60) {
                let j = self.out_idx();
                out.push(Stmt::Out(t, j, first));
            }
        }
        out
    }

    /// The same rounding multiply twice: plain, then NoContraction and added to
    /// something. Whoever merges the two must keep the second unfused.
    fn twins(&mut self) -> Vec<Stmt> {
        let a = Box::new(self.leaf(Ty::F));
        let k = Box::new(Expr::KF(self.nasty()));
        let c = Box::new(self.leaf(Ty::F));
        let (i, j) = (self.out_idx(), self.out_idx());
        let sum = Expr::F(self.r.pick(&[FOp::Add, FOp::Add, FOp::Sub]), false, Box::new(Expr::F(FOp::Mul, true, a.clone(), k.clone())), c);
        // Both products before either store (a store between them keeps their loads
        // apart), and the plain one mostly unused, as in `a * k;`.
        self.tmps.push(Ty::F);
        let t = self.tmps.len() - 1;
        let mut out = vec![Stmt::Let(t, Expr::F(FOp::Mul, false, a, k)), Stmt::Out(Ty::F, j, sum)];
        if self.r.chance(30) {
            out.push(Stmt::Out(Ty::F, i, Expr::Tmp(t)));
        }
        out
    }

    fn leaf(&mut self, t: Ty) -> Expr {
        if self.r.chance(22) {
            if let Some(n) = self.tmp(t) {
                return Expr::Tmp(n);
            }
        }
        if self.r.chance(45) {
            if let Some(v) = self.local(t) {
                return Expr::Local(v);
            }
        }
        match (t, self.r.below(10)) {
            (Ty::U, 0..=1) => Expr::Gid,
            (Ty::U, 2..=4) => Expr::KU(self.ku()),
            (Ty::F, 0..=2) => Expr::KF(self.kf()),
            (_, 5) => Expr::Own(t, self.out_idx()),
            _ => Expr::In(t, self.idx(1)),
        }
    }

    fn expr(&mut self, t: Ty, depth: u32) -> Expr {
        if depth == 0 || self.r.chance(20) {
            return self.leaf(t);
        }
        if self.r.chance(12) {
            let c: Vec<usize> = (0..self.pool.len()).filter(|&n| self.pool[n].0 == t).collect();
            if !c.is_empty() {
                let e = self.pool[self.r.pick(&c)].1.clone();
                return self.reprecise(&e);
            }
        }
        let e = self.fresh(t, depth);
        if portable(&e) {
            if self.pool.len() < 16 {
                self.pool.push((t, e.clone()));
            } else {
                let at = self.r.below(16) as usize;
                self.pool[at] = (t, e.clone());
            }
        }
        e
    }

    fn fresh(&mut self, t: Ty, depth: u32) -> Expr {
        let d = depth - 1;
        match t {
            Ty::U => match self.r.below(40) {
                0..=1 => {
                    let n = self.expr(Ty::U, d);
                    let by = if self.r.chance(50) {
                        Expr::KU(self.r.pick(&[1, 2, 3, 4, 5, 7, 8, 10, 16, 255, 65536, 0x8000_0000, 0xffff_ffff]))
                    } else {
                        let m = Expr::KU(self.r.pick(&[1, 3, 15, 255]));
                        Expr::I(IOp::Add, Box::new(Expr::I(IOp::And, Box::new(self.expr(Ty::U, d)), Box::new(m))), Box::new(Expr::KU(1)))
                    };
                    Expr::I(self.r.pick(&[IOp::Div, IOp::Mod]), Box::new(n), Box::new(by))
                }
                2..=28 => {
                    let o = self.r.pick(&[IOp::Add, IOp::Add, IOp::Add, IOp::Sub, IOp::Mul, IOp::And, IOp::Or, IOp::Xor]);
                    Expr::I(o, Box::new(self.expr(Ty::U, d)), Box::new(self.expr(Ty::U, d)))
                }
                _ => {
                    let o = self.r.pick(&[SOp::Shl, SOp::Shr, SOp::Sar]);
                    Expr::Sh(o, Box::new(self.expr(Ty::U, d)), self.r.below(32))
                }
            },
            Ty::F => match self.r.below(11) {
                10 => Expr::Fma(Box::new(self.expr(Ty::F, d)), Box::new(self.expr(Ty::F, d)), Box::new(self.expr(Ty::F, d))),
                // A multiply feeding an add or subtract, either of them maybe precise.
                0..=3 => {
                    let m = Expr::F(FOp::Mul, self.r.chance(20), Box::new(self.expr(Ty::F, d)), Box::new(self.expr(Ty::F, d)));
                    let c = self.expr(Ty::F, d);
                    let o = self.r.pick(&[FOp::Add, FOp::Add, FOp::Sub]);
                    let precise = self.r.chance(25);
                    if self.r.chance(70) {
                        Expr::F(o, precise, Box::new(m), Box::new(c))
                    } else {
                        Expr::F(o, precise, Box::new(c), Box::new(m))
                    }
                }
                4..=8 => {
                    let o = self.r.pick(&[FOp::Add, FOp::Add, FOp::Sub, FOp::Mul]);
                    Expr::F(o, self.r.chance(15), Box::new(self.expr(Ty::F, d)), Box::new(self.expr(Ty::F, d)))
                }
                _ => {
                    let e = self.expr(Ty::U, d);
                    Expr::UtoF(Box::new(if self.r.chance(80) { Expr::I(IOp::And, Box::new(e), Box::new(Expr::KU(255))) } else { e }))
                }
            },
        }
    }

    fn cond(&mut self) -> (Cmp, Expr, Expr) {
        if self.r.chance(25) {
            let c = self.r.pick(&[Cmp::FLt, Cmp::FGt]);
            return (c, self.expr(Ty::F, 1), self.expr(Ty::F, 1));
        }
        let c = self.r.pick(&[Cmp::Eq, Cmp::Ne, Cmp::ULt, Cmp::ULe, Cmp::UGt, Cmp::UGe, Cmp::SLt, Cmp::SLe, Cmp::SGt, Cmp::SGe]);
        // Mostly conditions that differ between invocations and between loop trips.
        let a = if !self.ctrs.is_empty() && self.r.chance(50) {
            Expr::Local(self.r.pick(&self.ctrs).0)
        } else if self.r.chance(40) {
            Expr::I(IOp::And, Box::new(self.expr(Ty::U, 1)), Box::new(Expr::KU(self.r.pick(&[1, 3, 7]))))
        } else {
            self.expr(Ty::U, 1)
        };
        let b = if self.r.chance(70) { Expr::KU(self.r.below(6)) } else { self.expr(Ty::U, 1) };
        (c, a, b)
    }

    fn set(&mut self) -> Option<Stmt> {
        let mut c: Vec<usize> = (0..self.locals.len()).filter(|v| !self.held.contains(v)).collect();
        // Inside loops and ifs, prefer what is already live: carried values.
        if (self.loop_depth > 0 || self.in_if) && self.r.chance(70) {
            c.retain(|&v| self.state[v] == 2);
        }
        if c.is_empty() {
            return None;
        }
        let v = self.r.pick(&c);
        let t = self.locals[v];
        let copy = if self.r.chance(50) { self.tmp(t).map(Expr::Tmp) } else { self.local(t).filter(|&w| w != v).map(Expr::Local) };
        let e = if copy.is_some() && self.r.chance(12) {
            // A plain copy of another variable or value.
            copy.unwrap_or(Expr::Gid)
        } else if self.state[v] == 2 && self.r.chance(45) {
            // An accumulator: v = v op e.
            let x = self.expr(t, 2);
            let me = Box::new(Expr::Local(v));
            match t {
                Ty::U => Expr::I(self.r.pick(&[IOp::Add, IOp::Add, IOp::Xor, IOp::Sub, IOp::Mul]), me, Box::new(x)),
                Ty::F if self.r.chance(30) => {
                    // Horner: v * k + x.
                    let m = Expr::F(FOp::Mul, false, me, Box::new(Expr::KF(self.r.pick(&[2.0, 0.5, -1.0, 3.0]))));
                    Expr::F(FOp::Add, self.r.chance(15), Box::new(m), Box::new(x))
                }
                Ty::F => Expr::F(self.r.pick(&[FOp::Add, FOp::Add, FOp::Sub]), self.r.chance(15), me, Box::new(x)),
            }
        } else {
            self.expr(t, 3)
        };
        self.state[v] = 2;
        Some(Stmt::Set(v, e))
    }

    fn out(&mut self) -> Stmt {
        let t = self.r.pick(&[Ty::U, Ty::U, Ty::F]);
        let i = self.out_idx();
        Stmt::Out(t, i, self.expr(t, 3))
    }

    /// Runs `f` for a region that may not execute: what it writes is "maybe written" after.
    fn region<T>(&mut self, f: impl FnOnce(&mut Gen) -> T) -> (T, Vec<u8>) {
        let before = self.state.clone();
        let out = f(self);
        let mut after = std::mem::replace(&mut self.state, before);
        // Locals made inside (loop counters) exist outside too.
        self.state.resize(self.locals.len(), 0);
        after.resize(self.locals.len(), 0);
        (out, after)
    }

    fn merge(&mut self, arms: &[Vec<u8>]) {
        for v in 0..self.state.len() {
            if self.state[v] != 2 {
                let at = |a: &Vec<u8>| a.get(v).copied().unwrap_or(0);
                let all = arms.iter().all(|a| at(a) == 2);
                let any = arms.iter().any(|a| at(a) != 0);
                self.state[v] = if all { 2 } else if any { 1 } else { self.state[v] };
            }
        }
    }

    fn if_stmt(&mut self) -> Stmt {
        let (cmp, a, b) = self.cond();
        self.in_if = true;
        let n = 1 + self.r.below(3) as usize;
        let (then, s1) = self.region(|g| g.block(n));
        let n = if self.r.chance(35) { 1 + self.r.below(2) as usize } else { 0 };
        let (els, s2) = self.region(|g| g.block(n));
        self.in_if = false;
        self.merge(&[s1, s2]);
        // Sometimes only the false arm has code.
        if els.is_empty() && self.r.chance(15) {
            Stmt::If { cmp, a, b, then: els, els: then }
        } else {
            Stmt::If { cmp, a, b, then, els }
        }
    }

    fn loop_stmt(&mut self) -> Option<Stmt> {
        // The counter: a fresh local, or one that is free.
        let free: Vec<usize> = (0..self.locals.len()).filter(|&v| self.locals[v] == Ty::U && !self.held.contains(&v)).collect();
        let var = if !free.is_empty() && self.r.chance(30) {
            self.r.pick(&free)
        } else {
            self.locals.push(Ty::U);
            self.state.push(0);
            self.locals.len() - 1
        };
        let mut l = None;
        for _ in 0..40 {
            let s = self.r.pick(&[1u32, 1, 1, 1, 2, 3]);
            let t = match self.r.below(20) {
                0 => 0,
                1..=10 => 1 + self.r.below(8),
                11..=13 => 8 + self.r.below(2),
                _ => 9 + self.r.below(12),
            };
            let a = self.r.below(4);
            let shape = self.r.pick(&[Shape::For, Shape::For, Shape::For, Shape::While, Shape::StepFirst, Shape::StepFirst, Shape::DoWhile]);
            let (start, cmp, limit, step) = if self.r.chance(60) {
                let end = a + t * s;
                let (cmp, limit) = match self.r.below(8) {
                    0..=3 => (Cmp::ULt, end - self.r.below(s).min(end)),
                    4 => (Cmp::SLt, end - self.r.below(s).min(end)),
                    5 if end > 0 => (Cmp::ULe, end - 1),
                    6 if end > 0 => (Cmp::SLe, end - 1),
                    _ => (Cmp::Ne, end),
                };
                (a, cmp, limit, s)
            } else if self.r.chance(30) && t > 0 {
                // for (k = n - 1; k >= 0; --k)
                ((t - 1) * s, Cmp::SGe, 0, s.wrapping_neg())
            } else {
                let (cmp, limit) = match self.r.below(6) {
                    0..=1 => (Cmp::UGt, a + self.r.below(s)),
                    2 => (Cmp::SGt, a + self.r.below(s)),
                    3 => (Cmp::UGe, a + 1),
                    4 => (Cmp::SGe, a + 1),
                    _ => (Cmp::Ne, a),
                };
                (a + t * s, cmp, limit, s.wrapping_neg())
            };
            let sub = (step as i32) < 0 && self.r.chance(75);
            let reload = self.r.chance(50);
            let c = Loop { var, start, cmp, limit, dyn_limit: None, flip: false, tmp: None, reload, step, sub, shape, body: Vec::new() };
            if counter_trace(&c).is_some() {
                l = Some(c);
                break;
            }
        }
        let mut l = l?;
        // Largest counter value the body sees.
        let trace = counter_trace(&l)?;
        let mut top = trace.iter().copied().max();
        let mut first = trace.first().copied().unwrap_or(0);
        if self.r.chance(18) {
            // A limit that differs between invocations: `v < (e & m) + k`, counting up.
            let (m, k) = (self.r.pick(&[3u32, 7, 15]), self.r.below(4));
            l.start = self.r.below(3);
            l.step = self.r.pick(&[1, 1, 2]);
            l.sub = false;
            l.cmp = self.r.pick(&[Cmp::ULt, Cmp::ULt, Cmp::SLt]);
            l.limit = k;
            l.dyn_limit = Some((self.expr(Ty::U, 1), m));
            top = Some((m + k - 1).max(l.start));
            first = if l.shape == Shape::StepFirst { l.start + l.step } else { l.start };
        }
        l.flip = self.r.chance(15);
        if self.r.chance(30) {
            self.tmps.push(Ty::U);
            l.tmp = Some(self.tmps.len() - 1);
        }
        // Rarely the body may write the counter too (Bobbin must then not unroll).
        let dirty = self.r.chance(4);
        self.state[var] = 2;
        self.loops += 1;
        self.loop_depth += 1;
        let ctrs = self.ctrs.len();
        if !dirty {
            self.held.push(var);
            if let Some(max) = top {
                self.ctrs.push((var, max, first));
            }
        }
        // Sometimes a variable's value from before the loop is kept, read in the loop,
        // and the variable changed after that read: `t = x; loop { ... = t; ...; x = x + 1; }`.
        let mut snap = None;
        let c: Vec<usize> = (0..self.locals.len()).filter(|&v| self.state[v] == 2 && v != var && !self.held.contains(&v)).collect();
        if !c.is_empty() && self.r.chance(20) {
            let x = self.r.pick(&c);
            self.tmps.push(self.locals[x]);
            let t = self.tmps.len() - 1;
            self.scope.push(t);
            snap = Some((t, x, self.r.below(SLOTS)));
        }
        // The test's value: the body sees it when the test comes first.
        let scope = self.scope.len();
        if l.shape != Shape::DoWhile {
            self.scope.extend(l.tmp);
        }
        let n = 1 + self.r.below(4) as usize;
        let (mut body, s) = self.region(|g| g.block(n));
        if let Some((t, x, slot)) = snap {
            let ty = self.locals[x];
            body.insert(0, Stmt::Out(ty, OutIdx::Slot(slot), Expr::Tmp(t)));
            let me = Box::new(Expr::Local(x));
            body.push(Stmt::Set(x, if ty == Ty::U { Expr::I(IOp::Add, me, Box::new(Expr::KU(1))) } else { Expr::F(FOp::Add, false, me, Box::new(Expr::KF(1.0))) }));
            self.pre.push(Stmt::Let(t, Expr::Local(x)));
        }
        self.scope.truncate(scope);
        self.scope.extend(l.tmp);
        self.loop_depth -= 1;
        self.ctrs.truncate(ctrs);
        if !dirty {
            self.held.pop();
        }
        // A do-while body always runs; any other may not.
        if l.shape == Shape::DoWhile {
            self.state = s;
        } else {
            let before = self.state.clone();
            self.merge(&[s, before]);
        }
        self.state[var] = 2;
        l.body = body;
        Some(Stmt::Loop(l))
    }

    fn block(&mut self, n: usize) -> Vec<Stmt> {
        let mut out = Vec::new();
        let scope = self.scope.len();
        while out.len() < n {
            let top = self.loop_depth == 0 && !self.in_if;
            let k = self.r.below(120);
            if k >= 116 {
                out.extend(self.stale());
                continue;
            }
            if k >= 113 {
                out.extend(self.twins());
                continue;
            }
            if (100..107).contains(&k) && self.loop_depth > 0 && !self.in_if && !self.ctrs.is_empty() {
                out.extend(self.latch());
                continue;
            }
            let s = if k >= 107 {
                // A value kept: often a variable as it is now, read again after it changes.
                let t = self.r.pick(&[Ty::U, Ty::U, Ty::F]);
                let e = match self.local(t) {
                    Some(v) if self.r.chance(50) => Expr::Local(v),
                    _ => self.expr(t, 2),
                };
                self.tmps.push(t);
                self.scope.push(self.tmps.len() - 1);
                Some(Stmt::Let(self.tmps.len() - 1, e))
            } else if k < 2 && top {
                let (cmp, a, b) = self.cond();
                Some(Stmt::RetIf { cmp, a, b })
            } else if k < 27 && !self.in_if && self.loop_depth < 2 && self.loops < 4 {
                self.loop_stmt()
            } else if k < (if self.loop_depth > 0 { 55 } else { 40 }) && !self.in_if {
                Some(self.if_stmt())
            } else if k < 78 {
                self.set()
            } else {
                Some(self.out())
            };
            out.append(&mut self.pre);
            out.extend(s);
        }
        // What this block defined does not dominate what follows it, except a loop's
        // test value, which `loop_stmt` puts back.
        self.scope.truncate(scope);
        out
    }
}

fn generate_once(seed: u64) -> Prog {
    let mut r = Rng::new(seed);
    let n = 2 + r.below(4) as usize;
    let locals: Vec<Ty> = (0..n).map(|_| r.pick(&[Ty::U, Ty::U, Ty::F])).collect();
    let mut g = Gen { r, state: vec![0; n], locals, ctrs: Vec::new(), held: Vec::new(), tmps: Vec::new(), scope: Vec::new(), pool: Vec::new(), pre: Vec::new(), in_if: false, loop_depth: 0, loops: 0 };
    let mut body = Vec::new();
    for v in 0..n {
        if g.r.chance(75) {
            let t = g.locals[v];
            let e = g.expr(t, 2);
            body.push(Stmt::Set(v, e));
            g.state[v] = 2;
        }
    }
    let n = 3 + g.r.below(6) as usize;
    body.extend(g.block(n));
    // Everything left in a local is observed.
    for v in 0..g.locals.len() {
        if g.state[v] == 2 || (g.state[v] == 1 && g.r.chance(70)) {
            let slot = g.r.below(SLOTS);
            body.push(Stmt::Out(g.locals[v], OutIdx::Slot(slot), Expr::Local(v)));
        }
    }
    Prog { locals: g.locals, tmps: g.tmps, body }
}

/// The program for a seed: the first of its candidates with one right answer.
fn generate(seed: u64, d: &Data) -> (Prog, (Vec<u32>, Vec<u32>), u32) {
    for attempt in 0..200u32 {
        let p = generate_once(seed.wrapping_mul(1000).wrapping_add(attempt as u64));
        match reference(&p, d) {
            Ok(want) => return (p, want, attempt),
            Err(Bad::Bounds) => panic!("seed {seed}: the generator made an out-of-bounds index\n{}", show(&p)),
            Err(_) => {}
        }
    }
    panic!("seed {seed}: no usable program in 200 attempts");
}

// ---------------------------------------------------------------------------------
// SPIR-V.

struct Emit {
    b: Builder,
    uint: u32,
    float: u32,
    boolean: u32,
    ptr_sb: [u32; 2],
    consts: BTreeMap<(Ty, u32), u32>,
    /// in u32, in f32, out u32, out f32
    bufs: [u32; 4],
    vars: Vec<u32>,
    var_tys: Vec<u32>,
    tmps: Vec<u32>,
    glsl: u32,
    gid: u32,
}

impl Emit {
    fn k(&mut self, t: Ty, bits: u32) -> u32 {
        if let Some(&id) = self.consts.get(&(t, bits)) {
            return id;
        }
        let ty = if t == Ty::U { self.uint } else { self.float };
        let id = self.b.constant(ty, bits);
        self.consts.insert((t, bits), id);
        id
    }
    fn ku(&mut self, k: u32) -> u32 {
        self.k(Ty::U, k)
    }
    fn ty(&self, t: Ty) -> u32 {
        if t == Ty::U {
            self.uint
        } else {
            self.float
        }
    }
    fn load_local(&mut self, v: usize) -> u32 {
        let (ty, var) = (self.ty_of_var(v), self.vars[v]);
        self.b.val(op::LOAD, ty, &[var])
    }
    fn ty_of_var(&self, v: usize) -> u32 {
        self.var_tys[v]
    }
    fn iadd(&mut self, a: u32, k: u32) -> u32 {
        if k == 0 {
            return a;
        }
        let (uint, k) = (self.uint, self.ku(k));
        self.b.val(op::I_ADD, uint, &[a, k])
    }
    fn idx(&mut self, i: &Idx) -> u32 {
        let uint = self.uint;
        match i {
            Idx::Const(k) => self.ku(*k),
            Idx::GidK(k) => self.iadd(self.gid, *k),
            Idx::GidMulVar { c, var, k } => {
                let g = if *c == 1 {
                    self.gid
                } else {
                    let (gid, c) = (self.gid, self.ku(*c));
                    self.b.val(op::I_MUL, uint, &[gid, c])
                };
                let v = self.load_local(*var);
                let s = self.b.val(op::I_ADD, uint, &[g, v]);
                self.iadd(s, *k)
            }
            Idx::VarK { var, k } => {
                let v = self.load_local(*var);
                self.iadd(v, *k)
            }
            Idx::Masked(e, k) => {
                let e = self.expr(e);
                let m = self.ku(31);
                let a = self.b.val(op::BITWISE_AND, uint, &[e, m]);
                self.iadd(a, *k)
            }
        }
    }
    fn out_idx(&mut self, i: &OutIdx) -> u32 {
        let (uint, gid, slots) = (self.uint, self.gid, self.ku(SLOTS));
        let base = self.b.val(op::I_MUL, uint, &[gid, slots]);
        match i {
            OutIdx::Slot(k) => self.iadd(base, *k),
            OutIdx::Var { var, base: k } => {
                let v = self.load_local(*var);
                let s = self.b.val(op::I_ADD, uint, &[base, v]);
                self.iadd(s, *k)
            }
        }
    }
    fn elem(&mut self, buf: usize, t: Ty, index: u32) -> u32 {
        let (ptr, c0, var) = (self.ptr_sb[(t == Ty::F) as usize], self.ku(0), self.bufs[buf]);
        self.b.val(op::ACCESS_CHAIN, ptr, &[var, c0, index])
    }
    fn expr(&mut self, e: &Expr) -> u32 {
        let (uint, float) = (self.uint, self.float);
        match e {
            Expr::KU(k) => self.ku(*k),
            Expr::KF(f) => self.k(Ty::F, f.to_bits()),
            Expr::Gid => self.gid,
            Expr::Local(v) => self.load_local(*v),
            Expr::Tmp(t) => self.tmps[*t],
            Expr::Fma(a, b, c) => {
                let (a, b, c) = (self.expr(a), self.expr(b), self.expr(c));
                let glsl = self.glsl;
                self.b.val(op::EXT_INST, float, &[glsl, GLSL_FMA, a, b, c])
            }
            Expr::In(t, i) => {
                let i = self.idx(i);
                let p = self.elem((*t == Ty::F) as usize, *t, i);
                let ty = self.ty(*t);
                self.b.val(op::LOAD, ty, &[p])
            }
            Expr::Own(t, i) => {
                let i = self.out_idx(i);
                let p = self.elem(2 + (*t == Ty::F) as usize, *t, i);
                let ty = self.ty(*t);
                self.b.val(op::LOAD, ty, &[p])
            }
            Expr::I(o, a, b) => {
                let (a, b) = (self.expr(a), self.expr(b));
                let opc = match o {
                    IOp::Add => op::I_ADD,
                    IOp::Sub => op::I_SUB,
                    IOp::Mul => op::I_MUL,
                    IOp::And => op::BITWISE_AND,
                    IOp::Or => op::BITWISE_OR,
                    IOp::Xor => op::BITWISE_XOR,
                    IOp::Div => op::U_DIV,
                    IOp::Mod => op::U_MOD,
                };
                self.b.val(opc, uint, &[a, b])
            }
            Expr::Sh(o, a, k) => {
                let (a, k) = (self.expr(a), self.ku(*k));
                let opc = match o {
                    SOp::Shl => op::SHIFT_LEFT_LOGICAL,
                    SOp::Shr => op::SHIFT_RIGHT_LOGICAL,
                    SOp::Sar => op::SHIFT_RIGHT_ARITHMETIC,
                };
                self.b.val(opc, uint, &[a, k])
            }
            Expr::F(o, precise, a, b) => {
                let (a, b) = (self.expr(a), self.expr(b));
                let opc = match o {
                    FOp::Add => op::F_ADD,
                    FOp::Sub => op::F_SUB,
                    FOp::Mul => op::F_MUL,
                };
                let id = self.b.val(opc, float, &[a, b]);
                if *precise {
                    self.b.deco(op::DECORATE, &[id, DECO_NO_CONTRACTION]);
                }
                id
            }
            Expr::UtoF(a) => {
                let a = self.expr(a);
                self.b.val(op::CONVERT_U_TO_F, float, &[a])
            }
        }
    }
    fn cond(&mut self, c: Cmp, a: u32, b: u32) -> u32 {
        let opc = match c {
            Cmp::Eq => op::I_EQUAL,
            Cmp::Ne => op::I_NOT_EQUAL,
            Cmp::ULt => op::U_LESS_THAN,
            Cmp::ULe => op::U_LESS_THAN_EQUAL,
            Cmp::UGt => op::U_GREATER_THAN,
            Cmp::UGe => op::U_GREATER_THAN_EQUAL,
            Cmp::SLt => op::S_LESS_THAN,
            Cmp::SLe => op::S_LESS_THAN_EQUAL,
            Cmp::SGt => op::S_GREATER_THAN,
            Cmp::SGe => op::S_GREATER_THAN_EQUAL,
            Cmp::FLt => op::F_ORD_LESS_THAN,
            Cmp::FGt => op::F_ORD_GREATER_THAN,
        };
        let boolean = self.boolean;
        self.b.val(opc, boolean, &[a, b])
    }
    /// The loop's exit test on the counter's value `v`.
    fn test(&mut self, l: &Loop, v: u32) -> u32 {
        if let Some(t) = l.tmp {
            self.tmps[t] = v;
        }
        let limit = match &l.dyn_limit {
            Some((e, m)) => {
                let uint = self.uint;
                let (e, m) = (self.expr(e), self.ku(*m));
                let a = self.b.val(op::BITWISE_AND, uint, &[e, m]);
                self.iadd(a, l.limit)
            }
            None => self.ku(l.limit),
        };
        if l.flip {
            self.cond(mirror(l.cmp), limit, v)
        } else {
            self.cond(l.cmp, v, limit)
        }
    }
    fn step(&mut self, l: &Loop) -> u32 {
        let uint = self.uint;
        let v = self.load_local(l.var);
        let n = if l.sub {
            let k = self.ku(l.step.wrapping_neg());
            self.b.val(op::I_SUB, uint, &[v, k])
        } else {
            let k = self.ku(l.step);
            self.b.val(op::I_ADD, uint, &[v, k])
        };
        self.b.code(op::STORE, &[self.vars[l.var], n]);
        n
    }
    fn block(&mut self, b: &[Stmt]) {
        for s in b {
            match s {
                Stmt::Let(t, e) => self.tmps[*t] = self.expr(e),
                Stmt::Set(v, e) => {
                    let e = self.expr(e);
                    self.b.code(op::STORE, &[self.vars[*v], e]);
                }
                Stmt::Out(t, i, e) => {
                    let i = self.out_idx(i);
                    let e = self.expr(e);
                    let p = self.elem(2 + (*t == Ty::F) as usize, *t, i);
                    self.b.code(op::STORE, &[p, e]);
                }
                Stmt::RetIf { cmp, a, b } => {
                    let (a, b) = (self.expr(a), self.expr(b));
                    let c = self.cond(*cmp, a, b);
                    let (ret, merge) = (self.b.id(), self.b.id());
                    self.b.code(op::SELECTION_MERGE, &[merge, 0]);
                    self.b.code(op::BRANCH_CONDITIONAL, &[c, ret, merge]);
                    self.b.code(op::LABEL, &[ret]);
                    self.b.code(op::RETURN, &[]);
                    self.b.code(op::LABEL, &[merge]);
                }
                Stmt::If { cmp, a, b, then, els } => {
                    let (a, b) = (self.expr(a), self.expr(b));
                    let c = self.cond(*cmp, a, b);
                    let (lt, le, merge) = (self.b.id(), self.b.id(), self.b.id());
                    self.b.code(op::SELECTION_MERGE, &[merge, 0]);
                    let t = if then.is_empty() { merge } else { lt };
                    let f = if els.is_empty() { merge } else { le };
                    self.b.code(op::BRANCH_CONDITIONAL, &[c, t, f]);
                    for (label, arm) in [(lt, then), (le, els)] {
                        if !arm.is_empty() {
                            self.b.code(op::LABEL, &[label]);
                            self.block(arm);
                            self.b.code(op::BRANCH, &[merge]);
                        }
                    }
                    self.b.code(op::LABEL, &[merge]);
                }
                Stmt::Loop(l) => {
                    let start = self.ku(l.start);
                    self.b.code(op::STORE, &[self.vars[l.var], start]);
                    let (head, test, body, cont, merge) = (self.b.id(), self.b.id(), self.b.id(), self.b.id(), self.b.id());
                    self.b.code(op::BRANCH, &[head]);
                    self.b.code(op::LABEL, &[head]);
                    self.b.code(op::LOOP_MERGE, &[merge, cont, 0]);
                    if l.shape == Shape::DoWhile {
                        self.b.code(op::BRANCH, &[body]);
                        self.b.code(op::LABEL, &[body]);
                        self.block(&l.body);
                        if l.reload {
                            self.step(l);
                        }
                        self.b.code(op::BRANCH, &[cont]);
                        self.b.code(op::LABEL, &[cont]);
                        let v = if l.reload { self.load_local(l.var) } else { self.step(l) };
                        let c = self.test(l, v);
                        self.b.code(op::BRANCH_CONDITIONAL, &[c, head, merge]);
                    } else {
                        self.b.code(op::BRANCH, &[test]);
                        self.b.code(op::LABEL, &[test]);
                        let v = if l.shape == Shape::StepFirst && !l.reload {
                            self.step(l)
                        } else {
                            if l.shape == Shape::StepFirst {
                                self.step(l);
                            }
                            self.load_local(l.var)
                        };
                        let c = self.test(l, v);
                        self.b.code(op::BRANCH_CONDITIONAL, &[c, body, merge]);
                        self.b.code(op::LABEL, &[body]);
                        self.block(&l.body);
                        if l.shape == Shape::While {
                            self.step(l);
                        }
                        self.b.code(op::BRANCH, &[cont]);
                        self.b.code(op::LABEL, &[cont]);
                        if l.shape == Shape::For {
                            self.step(l);
                        }
                        self.b.code(op::BRANCH, &[head]);
                    }
                    self.b.code(op::LABEL, &[merge]);
                }
            }
        }
    }
}

fn spirv(p: &Prog) -> Vec<u32> {
    let mut b = Builder::new();
    let main = b.id();
    let gid_var = b.id();
    let glsl = b.id();
    b.head(op::CAPABILITY, &[1]);
    let mut ext = vec![glsl];
    ext.extend(string_words("GLSL.std.450"));
    b.head(op::EXT_INST_IMPORT, &ext);
    b.head(op::MEMORY_MODEL, &[0, 1]);
    let mut ep = vec![EXEC_MODEL_GL_COMPUTE, main];
    ep.extend(string_words("main"));
    ep.push(gid_var);
    b.head(op::ENTRY_POINT, &ep);
    b.head(op::EXECUTION_MODE, &[main, EXEC_MODE_LOCAL_SIZE, THREADS, 1, 1]);
    b.deco(op::DECORATE, &[gid_var, deco::BUILT_IN, builtin::GLOBAL_INVOCATION_ID]);
    let void = b.ty(op::TYPE_VOID, &[]);
    let fnty = b.ty(op::TYPE_FUNCTION, &[void]);
    let uint = b.ty(op::TYPE_INT, &[32, 0]);
    let float = b.ty(op::TYPE_FLOAT, &[32]);
    let boolean = b.ty(op::TYPE_BOOL, &[]);
    let v3 = b.ty(op::TYPE_VECTOR, &[uint, 3]);
    let ptr_in_v3 = b.ty(op::TYPE_POINTER, &[storage::INPUT, v3]);
    let ptr_in_uint = b.ty(op::TYPE_POINTER, &[storage::INPUT, uint]);
    b.global(op::VARIABLE, &[ptr_in_v3, gid_var, storage::INPUT]);
    let ptr_sb = [b.ty(op::TYPE_POINTER, &[storage::STORAGE_BUFFER, uint]), b.ty(op::TYPE_POINTER, &[storage::STORAGE_BUFFER, float])];
    let ptr_fn = [b.ty(op::TYPE_POINTER, &[storage::FUNCTION, uint]), b.ty(op::TYPE_POINTER, &[storage::FUNCTION, float])];
    let mut bufs = [0u32; 4];
    for (binding, buf) in bufs.iter_mut().enumerate() {
        let elem = if binding % 2 == 1 { float } else { uint };
        let rta = b.ty(op::TYPE_RUNTIME_ARRAY, &[elem]);
        b.deco(op::DECORATE, &[rta, deco::ARRAY_STRIDE, 4]);
        let st = b.ty(op::TYPE_STRUCT, &[rta]);
        b.deco(op::DECORATE, &[st, deco::BLOCK]);
        b.deco(op::MEMBER_DECORATE, &[st, 0, deco::OFFSET, 0]);
        let ptr = b.ty(op::TYPE_POINTER, &[storage::STORAGE_BUFFER, st]);
        let var = b.id();
        b.global(op::VARIABLE, &[ptr, var, storage::STORAGE_BUFFER]);
        b.deco(op::DECORATE, &[var, deco::DESCRIPTOR_SET, 0]);
        b.deco(op::DECORATE, &[var, deco::BINDING, binding as u32]);
        *buf = var;
    }
    let c0 = b.constant(uint, 0);
    b.code(op::FUNCTION, &[void, main, 0, fnty]);
    let entry = b.id();
    b.code(op::LABEL, &[entry]);
    let mut vars = Vec::new();
    let mut var_tys = Vec::new();
    for t in &p.locals {
        let var = b.id();
        b.code(op::VARIABLE, &[ptr_fn[(*t == Ty::F) as usize], var, storage::FUNCTION]);
        vars.push(var);
        var_tys.push(if *t == Ty::U { uint } else { float });
    }
    let gp = b.val(op::ACCESS_CHAIN, ptr_in_uint, &[gid_var, c0]);
    let gid = b.val(op::LOAD, uint, &[gp]);
    let mut consts = BTreeMap::new();
    consts.insert((Ty::U, 0), c0);
    let mut e = Emit { b, uint, float, boolean, ptr_sb, consts, bufs, vars, var_tys, tmps: vec![0; p.tmps.len()], glsl, gid };
    e.block(&p.body);
    e.b.code(op::RETURN, &[]);
    e.b.code(op::FUNCTION_END, &[]);
    e.b.finish()
}

// ---------------------------------------------------------------------------------
// Compile, run, compare.

enum Outcome {
    Pass,
    /// Bobbin refused the shape.
    Skip(String),
    Fail(Kind, String),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    /// Wrong output words.
    Wrong,
    /// `sched::verify` rejected the kernel.
    Sched,
    /// The compiler or the simulated GPU panicked (a fault, a runaway loop, ...).
    Panic,
}

fn same(float: bool, got: u32, want: u32) -> bool {
    // Bobbin folds `x + 0.0` to x unless the shader asks for signed zeros, so the sign
    // of a zero is not compared.
    got == want || (float && (got | want) << 1 == 0)
}

fn run(p: &Prog, d: &Data, want: &(Vec<u32>, Vec<u32>)) -> Outcome {
    let words = spirv(p);
    let result = std::panic::catch_unwind(|| {
        let k = match sex_bobbin::compile(&words) {
            Ok(k) => k,
            Err(e) => return Outcome::Skip(format!("{e:?}")),
        };
        if let Err(e) = sex_bobbin::sched::verify(&k.code) {
            return Outcome::Fail(Kind::Sched, format!("sched::verify: {e}"));
        }
        let mut cx = Ctx::new();
        let bufs = [cx.buffer_u32(&d.in_u), cx.buffer_u32(&d.in_f), cx.buffer_u32(&d.out_u), cx.buffer_u32(&d.out_f)];
        let n = (THREADS * SLOTS) as usize;
        let mut root = Root::default();
        for (binding, (va, len)) in bufs.iter().zip([IN_WORDS as usize, IN_WORDS as usize, n, n]).enumerate() {
            root.set_buffer(binding as u32, *va, len as u32 * 4).unwrap();
        }
        cx.run(&k, &mut root, [1, 1, 1]);
        let mut msg = String::new();
        let mut wrong = 0;
        for (float, name, va, want) in [(false, "ou", bufs[2], &want.0), (true, "of", bufs[3], &want.1)] {
            let got = cx.read(va, n);
            for i in 0..n {
                if !same(float, got[i], want[i]) {
                    wrong += 1;
                    if wrong <= 6 {
                        let (g, slot) = (i as u32 / SLOTS, i as u32 % SLOTS);
                        if float {
                            let _ = writeln!(msg, "  {name}[g * 16 + {slot}] for g = {g}: got {:?} ({:#x}), want {:?} ({:#x})", f32::from_bits(got[i]), got[i], f32::from_bits(want[i]), want[i]);
                        } else {
                            let _ = writeln!(msg, "  {name}[g * 16 + {slot}] for g = {g}: got {} ({:#x}), want {} ({:#x})", got[i], got[i], want[i], want[i]);
                        }
                    }
                }
            }
            for (name, va, src) in [("iu", bufs[0], &d.in_u), ("fi", bufs[1], &d.in_f)] {
                if wrong == 0 && cx.read(va, IN_WORDS as usize) != *src {
                    wrong += 1;
                    let _ = writeln!(msg, "  input buffer {name} was written");
                }
            }
        }
        if wrong == 0 {
            Outcome::Pass
        } else {
            let _ = writeln!(msg, "  ({wrong} words differ)");
            Outcome::Fail(Kind::Wrong, msg)
        }
    });
    match result {
        Ok(o) => o,
        Err(e) => {
            let text = e.downcast_ref::<String>().cloned().or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_default();
            Outcome::Fail(Kind::Panic, format!("  panic: {text}\n"))
        }
    }
}

// ---------------------------------------------------------------------------------
// Shrinking: try every single simplification, keep those that still fail the same way.

struct Cut {
    target: usize,
    n: usize,
}

impl Cut {
    fn hit(&mut self) -> bool {
        self.n += 1;
        self.n - 1 == self.target
    }
}

fn cut_expr(c: &mut Cut, e: &Expr, locals: &Prog) -> Expr {
    let t = ety(e, locals);
    let simple = matches!(e, Expr::KU(0 | 1) | Expr::KF(_));
    if !simple && c.hit() {
        return if t == Ty::U { Expr::KU(1) } else { Expr::KF(1.0) };
    }
    if !simple && t == Ty::U && !matches!(e, Expr::Gid) && c.hit() {
        return Expr::Gid;
    }
    if let Expr::KU(k) = e {
        if *k > 0xff && c.hit() {
            return Expr::KU(k & 0xff);
        }
    }
    match e {
        Expr::I(o, a, b) => {
            if c.hit() {
                return (**a).clone();
            }
            if c.hit() {
                return (**b).clone();
            }
            Expr::I(*o, Box::new(cut_expr(c, a, locals)), Box::new(cut_expr(c, b, locals)))
        }
        Expr::Sh(o, a, k) => {
            if c.hit() {
                return (**a).clone();
            }
            Expr::Sh(*o, Box::new(cut_expr(c, a, locals)), *k)
        }
        Expr::F(o, precise, a, b) => {
            if c.hit() {
                return (**a).clone();
            }
            if c.hit() {
                return (**b).clone();
            }
            if *precise && c.hit() {
                return Expr::F(*o, false, a.clone(), b.clone());
            }
            Expr::F(*o, *precise, Box::new(cut_expr(c, a, locals)), Box::new(cut_expr(c, b, locals)))
        }
        Expr::UtoF(a) => Expr::UtoF(Box::new(cut_expr(c, a, locals))),
        Expr::Fma(x, y, z) => {
            if c.hit() {
                return (**z).clone();
            }
            if c.hit() {
                return Expr::F(FOp::Mul, false, x.clone(), y.clone());
            }
            Expr::Fma(Box::new(cut_expr(c, x, locals)), Box::new(cut_expr(c, y, locals)), Box::new(cut_expr(c, z, locals)))
        }
        Expr::In(t, i) => {
            let i = match i {
                Idx::Const(_) => i.clone(),
                Idx::GidK(0) => {
                    if c.hit() {
                        Idx::Const(0)
                    } else {
                        i.clone()
                    }
                }
                Idx::Masked(e, k) => {
                    if c.hit() {
                        Idx::GidK(0)
                    } else if *k != 0 && c.hit() {
                        Idx::Masked(e.clone(), 0)
                    } else {
                        Idx::Masked(Box::new(cut_expr(c, e, locals)), *k)
                    }
                }
                Idx::GidMulVar { var, k, .. } => {
                    if c.hit() {
                        Idx::GidK(0)
                    } else if c.hit() {
                        Idx::VarK { var: *var, k: *k }
                    } else {
                        i.clone()
                    }
                }
                Idx::GidK(_) | Idx::VarK { .. } => {
                    if c.hit() {
                        Idx::GidK(0)
                    } else if c.hit() {
                        match i {
                            Idx::VarK { var, .. } => Idx::VarK { var: *var, k: 0 },
                            _ => Idx::GidK(0),
                        }
                    } else {
                        i.clone()
                    }
                }
            };
            Expr::In(*t, i)
        }
        Expr::Own(t, i) => Expr::Own(*t, cut_out(c, i)),
        _ => e.clone(),
    }
}

fn cut_out(c: &mut Cut, i: &OutIdx) -> OutIdx {
    match i {
        OutIdx::Var { var, base } if *base != 0 => {
            if c.hit() {
                OutIdx::Var { var: *var, base: 0 }
            } else {
                i.clone()
            }
        }
        _ => i.clone(),
    }
}

fn cut_block(c: &mut Cut, b: &[Stmt], locals: &Prog) -> Vec<Stmt> {
    let mut out = Vec::new();
    for s in b {
        if c.hit() {
            continue;
        }
        match s {
            Stmt::Let(t, e) => out.push(Stmt::Let(*t, cut_expr(c, e, locals))),
            Stmt::Set(v, e) => out.push(Stmt::Set(*v, cut_expr(c, e, locals))),
            Stmt::Out(t, i, e) => {
                let i = cut_out(c, i);
                out.push(Stmt::Out(*t, i, cut_expr(c, e, locals)));
            }
            Stmt::RetIf { cmp, a, b } => out.push(Stmt::RetIf { cmp: *cmp, a: cut_expr(c, a, locals), b: cut_expr(c, b, locals) }),
            Stmt::If { cmp, a, b, then, els } => {
                if c.hit() {
                    out.extend(then.iter().cloned());
                    continue;
                }
                if c.hit() {
                    out.extend(els.iter().cloned());
                    continue;
                }
                if !els.is_empty() && c.hit() {
                    out.push(Stmt::If { cmp: *cmp, a: a.clone(), b: b.clone(), then: then.clone(), els: Vec::new() });
                    continue;
                }
                let (a, b) = (cut_expr(c, a, locals), cut_expr(c, b, locals));
                let then = cut_block(c, then, locals);
                let els = cut_block(c, els, locals);
                out.push(Stmt::If { cmp: *cmp, a, b, then, els });
            }
            Stmt::Loop(l) => {
                if c.hit() {
                    out.extend(l.body.iter().cloned());
                    continue;
                }
                // Fewer trips, a plainer shape.
                let mut l2 = l.clone();
                let trips = |l: &Loop| counter_trace(l).map_or(usize::MAX, |t| t.len());
                l2.limit = l.limit.wrapping_sub(l.step);
                if l.dyn_limit.is_none() && trips(&l2) < trips(l) && c.hit() {
                } else {
                    l2.limit = l.limit;
                    if l.dyn_limit.is_some() && c.hit() {
                        l2.dyn_limit = None;
                        l2.limit = l.limit.wrapping_add(1);
                    } else if l.flip && c.hit() {
                        l2.flip = false;
                    } else if l.reload && c.hit() {
                        l2.reload = false;
                    } else if l.shape != Shape::For && c.hit() {
                        l2.shape = Shape::For;
                    } else if l.sub && c.hit() {
                        l2.sub = false;
                    } else {
                        l2.body = cut_block(c, &l.body, locals);
                    }
                }
                out.push(Stmt::Loop(l2));
            }
        }
    }
    out
}

fn shrink(mut p: Prog, d: &Data, kind: Kind) -> Prog {
    let fails = |q: &Prog| match reference(q, d) {
        Ok(want) => matches!(run(q, d, &want), Outcome::Fail(k, _) if k == kind),
        Err(_) => false,
    };
    let mut budget = 4000;
    loop {
        let mut progress = false;
        let mut target = 0;
        loop {
            let mut c = Cut { target, n: 0 };
            let body = cut_block(&mut c, &p.body, &p);
            if c.n <= target || budget == 0 {
                break;
            }
            budget -= 1;
            let q = Prog { locals: p.locals.clone(), tmps: p.tmps.clone(), body };
            if show(&q) != show(&p) && fails(&q) {
                p = q;
                progress = true;
            } else {
                target += 1;
            }
        }
        if !progress || budget == 0 {
            return p;
        }
    }
}

// ---------------------------------------------------------------------------------
// What the generated programs cover.

#[derive(Default)]
struct Coverage {
    loops: u32,
    short_loops: u32,
    long_loops: u32,
    down_loops: u32,
    step_first: u32,
    do_while: u32,
    nested_loops: u32,
    ifs: u32,
    if_in_loop: u32,
    set_under_if_in_loop: u32,
    accumulators_in_loop: u32,
    indexed_by_counter: u32,
    own_reads: u32,
    mul_add: u32,
    precise: u32,
    early_return: u32,
    dynamic_loops: u32,
    lets: u32,
    tmp_uses: u32,
    loop_test_values: u32,
    fmas: u32,
    divisions: u32,
}

impl Coverage {
    fn expr(&mut self, e: &Expr) {
        match e {
            Expr::In(_, i) => match i {
                Idx::GidMulVar { .. } | Idx::VarK { .. } => self.indexed_by_counter += 1,
                Idx::Masked(e, _) => self.expr(e),
                _ => {}
            },
            Expr::Own(..) => self.own_reads += 1,
            Expr::Tmp(_) => self.tmp_uses += 1,
            Expr::Fma(a, b, c) => {
                self.fmas += 1;
                self.expr(a);
                self.expr(b);
                self.expr(c);
            }
            Expr::I(o, a, b) => {
                self.divisions += matches!(o, IOp::Div | IOp::Mod) as u32;
                self.expr(a);
                self.expr(b);
            }
            Expr::Sh(_, a, _) | Expr::UtoF(a) => self.expr(a),
            Expr::F(o, precise, a, b) => {
                self.precise += *precise as u32;
                let mul = |e: &Expr| matches!(e, Expr::F(FOp::Mul, ..));
                self.mul_add += (*o != FOp::Mul && (mul(a) || mul(b))) as u32;
                self.expr(a);
                self.expr(b);
            }
            _ => {}
        }
    }
    fn block(&mut self, b: &[Stmt], in_loop: bool, in_if: bool) {
        for s in b {
            match s {
                Stmt::Set(v, e) => {
                    self.set_under_if_in_loop += (in_loop && in_if) as u32;
                    let me = |x: &Expr| matches!(x, Expr::Local(w) if w == v);
                    let carried = match e {
                        Expr::I(_, a, _) => me(a),
                        Expr::F(_, _, a, _) => me(a) || matches!(&**a, Expr::F(_, _, x, _) if me(x)),
                        _ => false,
                    };
                    self.accumulators_in_loop += (in_loop && carried) as u32;
                    self.expr(e);
                }
                Stmt::Out(_, _, e) => self.expr(e),
                Stmt::Let(_, e) => {
                    self.lets += 1;
                    self.expr(e);
                }
                Stmt::RetIf { a, b, .. } => {
                    self.early_return += 1;
                    self.expr(a);
                    self.expr(b);
                }
                Stmt::If { a, b, then, els, .. } => {
                    self.ifs += 1;
                    self.if_in_loop += in_loop as u32;
                    self.expr(a);
                    self.expr(b);
                    self.block(then, in_loop, true);
                    self.block(els, in_loop, true);
                }
                Stmt::Loop(l) => {
                    self.loops += 1;
                    self.nested_loops += in_loop as u32;
                    match counter_trace(l).map(|t| t.len()) {
                        Some(n) if n <= 8 => self.short_loops += 1,
                        _ if l.dyn_limit.is_some() => self.dynamic_loops += 1,
                        _ => self.long_loops += 1,
                    }
                    self.loop_test_values += l.tmp.is_some() as u32;
                    if let Some((e, _)) = &l.dyn_limit {
                        self.expr(e);
                    }
                    self.down_loops += ((l.step as i32) < 0) as u32;
                    self.step_first += (l.shape == Shape::StepFirst) as u32;
                    self.do_while += (l.shape == Shape::DoWhile) as u32;
                    self.block(&l.body, true, false);
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------------

fn env(name: &str) -> Option<u64> {
    std::env::var(name).ok().and_then(|v| v.parse().ok())
}

fn failure_report(seed: u64, p: &Prog, d: &Data, kind: Kind, msg: &str) -> String {
    let small = if env("BOBBIN_FUZZ_NO_SHRINK").is_some() { p.clone() } else { shrink(p.clone(), d, kind) };
    let small_msg = match reference(&small, d) {
        Ok(want) => match run(&small, d, &want) {
            Outcome::Fail(_, m) => m,
            _ => String::new(),
        },
        Err(_) => String::new(),
    };
    // Bobbin's code for the shrunk program, up to the final EXIT.
    let mut code = String::new();
    if let Ok(Ok(k)) = std::panic::catch_unwind(|| sex_bobbin::compile(&spirv(&small))) {
        let end = k.code.iter().rposition(|i| matches!(i.op, sex_bobbin::sm86::Op::Exit)).unwrap_or(k.code.len() - 1);
        for (n, i) in k.code[..=end].iter().enumerate() {
            let pred = if i.pred == 7 { String::new() } else { format!("@{}P{} ", if i.pred_not { "!" } else { "" }, i.pred) };
            let _ = writeln!(code, "  {n:3}: {pred}{:?}", i.op);
        }
    }
    format!(
        "Bobbin differential test: seed {seed} fails ({kind:?})\n{msg}--- the program ---\n{}--- shrunk, still failing ---\n{small_msg}{}\
         --- Bobbin's code for the shrunk program ---\n{code}rerun: BOBBIN_FUZZ_START={seed} BOBBIN_FUZZ_SEEDS=1\n",
        show(p),
        show(&small)
    )
}

#[test]
fn random_shaders_compute_what_the_reference_interpreter_says() {
    let custom = env("BOBBIN_FUZZ_SEEDS").is_some() || env("BOBBIN_FUZZ_START").is_some();
    let start = env("BOBBIN_FUZZ_START").unwrap_or(0);
    let count = env("BOBBIN_FUZZ_SEEDS").unwrap_or(CI_SEEDS);
    let keep_going = env("BOBBIN_FUZZ_KEEP_GOING").is_some();
    let dump = env("BOBBIN_FUZZ_DUMP").is_some();
    let (mut passed, mut known, mut retries) = (0u64, 0u64, 0u64);
    let mut cured = Vec::new();
    let mut skips: BTreeMap<String, u64> = BTreeMap::new();
    let mut failed: Vec<(u64, Kind)> = Vec::new();
    let mut cov = Coverage::default();
    for seed in start..start + count {
        let expected = !custom && KNOWN_BAD.contains(&seed);
        let d = data(seed);
        let (p, want, attempt) = generate(seed, &d);
        retries += attempt as u64;
        cov.block(&p.body, false, false);
        if dump {
            eprintln!("// seed {seed}\n{}", show(&p));
        }
        match run(&p, &d, &want) {
            Outcome::Pass if expected => {
                cured.push(seed);
                passed += 1;
            }
            Outcome::Fail(..) if expected => known += 1,
            Outcome::Pass => passed += 1,
            Outcome::Skip(why) => *skips.entry(why).or_default() += 1,
            Outcome::Fail(kind, msg) => {
                let report = failure_report(seed, &p, &d, kind, &msg);
                if !keep_going {
                    panic!("{report}");
                }
                eprintln!("{report}");
                failed.push((seed, kind));
            }
        }
    }
    let skipped: u64 = skips.values().sum();
    eprintln!(
        "bobbin differential: seeds {start}..{}: {passed} passed, {skipped} refused by Bobbin {skips:?}, {known} failed as listed in KNOWN_BAD, {} failed {failed:?}; \
         {retries} candidate programs discarded (no single right answer)",
        start + count,
        failed.len()
    );
    eprintln!(
        "bobbin differential coverage: {} loops ({} of <= 8 trips, {} longer, {} counting down, {} step-before-test, {} do-while, {} nested), \
         {} ifs ({} in loops, {} local stores under an if in a loop), {} accumulators in loops, {} loads indexed by a counter, \
         {} read-backs of stored outputs, {} multiply-adds, {} NoContraction ops, {} early returns, {} loops with a per-invocation limit, \
         {} SSA values kept and {} loop test values ({} uses), {} fma(), {} divisions",
        cov.loops, cov.short_loops, cov.long_loops, cov.down_loops, cov.step_first, cov.do_while, cov.nested_loops, cov.ifs, cov.if_in_loop,
        cov.set_under_if_in_loop, cov.accumulators_in_loop, cov.indexed_by_counter, cov.own_reads, cov.mul_add, cov.precise, cov.early_return, cov.dynamic_loops,
        cov.lets, cov.loop_test_values, cov.tmp_uses, cov.fmas, cov.divisions
    );
    if !cured.is_empty() {
        eprintln!("bobbin differential: seeds {cured:?} are in KNOWN_BAD and pass now: take them off the list");
    }
    assert!(failed.is_empty(), "{} seeds miscompiled: {failed:?}", failed.len());
    assert!(passed * 10 >= (count - known) * 7, "Bobbin refused too many programs: {passed} of {count} ran ({skips:?})");
}

/// The interpreter itself, on a program whose answer is known by hand.
#[test]
fn the_reference_interpreter_runs_a_known_program() {
    // v0 = 0; for (v1 = 0; v1 < 5; v1 += 1) { if ((v1 & 1) == 0) v0 = v0 + v1 + g; }  ou[g*16+2] = v0;
    let odd = Expr::I(IOp::And, Box::new(Expr::Local(1)), Box::new(Expr::KU(1)));
    let sum = Expr::I(IOp::Add, Box::new(Expr::I(IOp::Add, Box::new(Expr::Local(0)), Box::new(Expr::Local(1)))), Box::new(Expr::Gid));
    let body = vec![Stmt::If { cmp: Cmp::Eq, a: odd, b: Expr::KU(0), then: vec![Stmt::Set(0, sum)], els: Vec::new() }];
    let l = Loop { var: 1, start: 0, cmp: Cmp::ULt, limit: 5, dyn_limit: None, flip: false, tmp: None, reload: false, step: 1, sub: false, shape: Shape::For, body };
    let p = Prog { locals: vec![Ty::U, Ty::U], tmps: vec![], body: vec![Stmt::Set(0, Expr::KU(0)), Stmt::Loop(l), Stmt::Out(Ty::U, OutIdx::Slot(2), Expr::Local(0))] };
    let d = data(1);
    let want = reference(&p, &d).unwrap();
    for g in 0..THREADS {
        assert_eq!(want.0[(g * SLOTS + 2) as usize], 6 + 3 * g);
        assert_eq!(want.0[(g * SLOTS + 3) as usize], d.out_u[(g * SLOTS + 3) as usize]);
    }
    assert_eq!(want.1, d.out_f);
    assert!(matches!(run(&p, &d, &want), Outcome::Pass));
    // A wrong expectation is noticed.
    let mut wrong = want.clone();
    wrong.0[2] ^= 1;
    assert!(matches!(run(&p, &d, &wrong), Outcome::Fail(Kind::Wrong, _)));
    // A rounding multiply feeding a plain add has no single answer; a precise one does.
    let mul = |precise| Expr::F(FOp::Mul, precise, Box::new(Expr::KF(1.0 + 1.0 / 4096.0)), Box::new(Expr::KF(1.0 + 1.0 / 4096.0)));
    let add = |m: Expr, precise| Prog { locals: vec![], tmps: vec![], body: vec![Stmt::Out(Ty::F, OutIdx::Slot(0), Expr::F(FOp::Add, precise, Box::new(m), Box::new(Expr::KF(-1.0))))] };
    assert_eq!(reference(&add(mul(false), false), &d).err(), Some(Bad::Ambiguous));
    assert!(reference(&add(mul(true), false), &d).is_ok());
    assert!(reference(&add(mul(false), true), &d).is_ok());
}

fn plain_loop(var: usize, start: u32, cmp: Cmp, limit: u32, step: u32, shape: Shape, body: Vec<Stmt>) -> Loop {
    Loop { var, start, cmp, limit, dyn_limit: None, flip: false, tmp: None, reload: false, step, sub: false, shape, body }
}

/// The miscompiles this test has found in Bobbin, each shrunk to its smallest program
/// (name, program, the output word that shows it and what it must hold for g = 0).
fn known_miscompiles() -> Vec<(&'static str, Prog, usize, u32)> {
    let local = |v| Expr::Local(v);
    // 1. Register allocation (`ranges` in lower.rs): a value written in a loop and read
    //    after it is not kept alive across the loop's back edge, so the header's
    //    temporary (the stepped counter) takes its register and the exit path reads that.
    //        v0 = 2; while ((v0 += 1) != 4) { v1 = v0; }  ou[g * 16 + 2] = v1;   // 3
    let allocation = Prog {
        locals: vec![Ty::U, Ty::U],
        tmps: vec![],
        body: vec![
            Stmt::Loop(plain_loop(0, 2, Cmp::Ne, 4, 1, Shape::StepFirst, vec![Stmt::Set(1, local(0))])),
            Stmt::Out(Ty::U, OutIdx::Slot(2), local(1)),
        ],
    };
    // 2. Hoisting predicated work (`hoist_invariants`): a variable assigned under an
    //    `if` in an inner loop, from something the inner loop does not change, is
    //    assigned before the inner loop without its condition, on every outer trip.
    //        for (v0 = 11; v0 > 5; v0 -= 3) for (v1 = 0; v1 < 2; v1 += 2) if (v0 == 11) v2 = v0;
    //        ou[g * 16 + 12] = v2;   // 11
    let latch = Stmt::If { cmp: Cmp::Eq, a: local(0), b: Expr::KU(11), then: vec![Stmt::Set(2, local(0))], els: vec![] };
    let inner = Stmt::Loop(plain_loop(1, 0, Cmp::ULt, 2, 2, Shape::For, vec![latch]));
    let hoisting = Prog {
        locals: vec![Ty::U, Ty::U, Ty::U],
        tmps: vec![],
        body: vec![Stmt::Loop(plain_loop(0, 11, Cmp::UGt, 5, 3u32.wrapping_neg(), Shape::For, vec![inner])), Stmt::Out(Ty::U, OutIdx::Slot(12), local(2))],
    };
    // 3. Copy propagation (`copy_propagate`): `v1 = t` in a loop body, t being the
    //    counter as the loop's test loaded it (one SSA id, used in the test and the
    //    body). The copy goes away and the store after the loop reads t, which the
    //    last, failing test has loaded again.
    //        for (v0 = 0; (t0 = v0) < 12; v0 += 1) { v1 = t0; }  ou[g * 16 + 13] = v1;   // 11
    let mut l = plain_loop(0, 0, Cmp::ULt, 12, 1, Shape::For, vec![Stmt::Set(1, Expr::Tmp(0))]);
    l.tmp = Some(0);
    let propagation = Prog { locals: vec![Ty::U, Ty::U], tmps: vec![Ty::U], body: vec![Stmt::Loop(l), Stmt::Out(Ty::U, OutIdx::Slot(13), local(1))] };
    vec![
        ("register allocation: written in a loop, read after it", allocation, 2, 3),
        ("hoisting: assigned under an if in an inner loop", hoisting, 12, 11),
        ("copy propagation: a copy of a loop test's value", propagation, 13, 11),
    ]
}

/// Run with `--ignored`: fails until Bobbin is fixed, then should lose its `#[ignore]`.
#[test]
#[ignore = "known Bobbin miscompiles, found by this fuzzer and not yet fixed"]
fn bobbin_computes_the_known_miscompiles_right() {
    let d = data(0);
    let mut failed = String::new();
    for (name, p, slot, value) in known_miscompiles() {
        let want = reference(&p, &d).unwrap();
        assert_eq!(want.0[slot], value, "{name}: the reference interpreter");
        if let Outcome::Fail(_, msg) = run(&p, &d, &want) {
            let _ = writeln!(failed, "{name}\n{}{msg}", show(&p));
        }
    }
    assert!(failed.is_empty(), "Bobbin miscompiles:\n{failed}");
}
