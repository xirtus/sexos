// SPDX-License-Identifier: GPL-3.0-only
//! More of `<math.h>` (double and float forms) and `<fenv.h>` for ported numeric code
//! (ICU, CPython, Mesa's util, WebKit's WTF). The maths is the `libm` crate; the
//! floating-point environment is the CPU's own (SSE's MXCSR and the x87 control and
//! status words), so rounding modes and exception flags behave as on any x86_64.
use crate::{c_char, c_int, c_long};

macro_rules! export {
    ($($item:item)*) => { $( #[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)] $item )* };
}

export! {
    pub extern "C" fn nearbyint(x: f64) -> f64 { libm::rint(x) }
    pub extern "C" fn nearbyintf(x: f32) -> f32 { libm::rintf(x) }
    pub unsafe extern "C" fn remquo(x: f64, y: f64, q: *mut c_int) -> f64 { let (r, k) = libm::remquo(x, y); unsafe { *q = k }; r }
    pub unsafe extern "C" fn remquof(x: f32, y: f32, q: *mut c_int) -> f32 { let (r, k) = libm::remquof(x, y); unsafe { *q = k }; r }
    pub unsafe extern "C" fn sincos(x: f64, s: *mut f64, c: *mut f64) { let (a, b) = libm::sincos(x); unsafe { *s = a; *c = b } }
    pub unsafe extern "C" fn sincosf(x: f32, s: *mut f32, c: *mut f32) { let (a, b) = libm::sincosf(x); unsafe { *s = a; *c = b } }
    pub extern "C" fn ilogb(x: f64) -> c_int { libm::ilogb(x) }
    pub extern "C" fn ilogbf(x: f32) -> c_int { libm::ilogbf(x) }
    pub extern "C" fn logb(x: f64) -> f64 { logb_of(x) }
    pub extern "C" fn logbf(x: f32) -> f32 { logb_of(x as f64) as f32 }
    pub extern "C" fn scalbln(x: f64, e: c_long) -> f64 { libm::scalbn(x, e.clamp(i32::MIN as c_long, i32::MAX as c_long) as i32) }
    pub extern "C" fn scalblnf(x: f32, e: c_long) -> f32 { libm::scalbnf(x, e.clamp(i32::MIN as c_long, i32::MAX as c_long) as i32) }
    pub unsafe extern "C" fn modff(x: f32, i: *mut f32) -> f32 { let (f, n) = libm::modff(x); unsafe { *i = n }; f }
    pub extern "C" fn exp10(x: f64) -> f64 { libm::exp10(x) }
    pub extern "C" fn exp10f(x: f32) -> f32 { libm::exp10f(x) }
    pub extern "C" fn pow10(x: f64) -> f64 { libm::exp10(x) }
    pub extern "C" fn pow10f(x: f32) -> f32 { libm::exp10f(x) }
    pub extern "C" fn lroundf(x: f32) -> c_long { libm::roundf(x) as c_long }
    pub extern "C" fn llroundf(x: f32) -> i64 { libm::roundf(x) as i64 }
    pub extern "C" fn drem(x: f64, y: f64) -> f64 { libm::remainder(x, y) }
    pub extern "C" fn dremf(x: f32, y: f32) -> f32 { libm::remainderf(x, y) }
    pub extern "C" fn finite(x: f64) -> c_int { x.is_finite() as c_int }
    pub extern "C" fn finitef(x: f32) -> c_int { x.is_finite() as c_int }
    pub extern "C" fn significand(x: f64) -> f64 { libm::scalbn(x, -libm::ilogb(x)) }
    pub extern "C" fn significandf(x: f32) -> f32 { libm::scalbnf(x, -libm::ilogbf(x)) }
    pub extern "C" fn j0(x: f64) -> f64 { libm::j0(x) }
    pub extern "C" fn j0f(x: f32) -> f32 { libm::j0f(x) }
    pub extern "C" fn j1(x: f64) -> f64 { libm::j1(x) }
    pub extern "C" fn j1f(x: f32) -> f32 { libm::j1f(x) }
    pub extern "C" fn jn(n: c_int, x: f64) -> f64 { libm::jn(n, x) }
    pub extern "C" fn jnf(n: c_int, x: f32) -> f32 { libm::jnf(n, x) }
    pub extern "C" fn y0(x: f64) -> f64 { libm::y0(x) }
    pub extern "C" fn y0f(x: f32) -> f32 { libm::y0f(x) }
    pub extern "C" fn y1(x: f64) -> f64 { libm::y1(x) }
    pub extern "C" fn y1f(x: f32) -> f32 { libm::y1f(x) }
    pub extern "C" fn yn(n: c_int, x: f64) -> f64 { libm::yn(n, x) }
    pub extern "C" fn ynf(n: c_int, x: f32) -> f32 { libm::ynf(n, x) }
    pub unsafe extern "C" fn lgamma_r(x: f64, sign: *mut c_int) -> f64 { let (v, s) = libm::lgamma_r(x); unsafe { *sign = s }; v }
    pub unsafe extern "C" fn lgammaf_r(x: f32, sign: *mut c_int) -> f32 { let (v, s) = libm::lgammaf_r(x); unsafe { *sign = s }; v }
    /// The quiet NaN (the tag string is ignored, as in musl).
    pub extern "C" fn nan(_tag: *const c_char) -> f64 { f64::NAN }
    pub extern "C" fn nanf(_tag: *const c_char) -> f32 { f32::NAN }
}

fn logb_of(x: f64) -> f64 {
    if x == 0.0 { return f64::NEG_INFINITY; }
    if !x.is_finite() { return x * x; }
    libm::ilogb(x) as f64
}

// ── <fenv.h> ─────────────────────────────────────────────────────────────────

const FE_ALL_EXCEPT: c_int = 0x3d; // INVALID 1, DIVBYZERO 4, OVERFLOW 8, UNDERFLOW 16, INEXACT 32
const ROUND_MASK: c_int = 0xc00;

/// musl's x86_64 fenv_t: the x87 environment (28 bytes) and MXCSR.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct fenv_t { x87: [u8; 28], mxcsr: u32 }

fn mxcsr() -> u32 {
    let mut v = 0u32;
    unsafe { core::arch::asm!("stmxcsr [{}]", in(reg) &mut v, options(nostack)) };
    v
}
fn set_mxcsr(v: u32) { unsafe { core::arch::asm!("ldmxcsr [{}]", in(reg) &v, options(nostack)) } }
fn x87_status() -> u16 {
    let s: u16;
    unsafe { core::arch::asm!("fnstsw ax", out("ax") s, options(nomem, nostack)) };
    s
}
fn x87_env() -> [u8; 28] {
    let mut e = [0u8; 28];
    // fnstenv masks all x87 exceptions as a side effect: load the saved state back.
    unsafe { core::arch::asm!("fnstenv [{0}]", "fldenv [{0}]", in(reg) e.as_mut_ptr(), options(nostack)) };
    e
}
fn set_x87_env(e: &[u8; 28]) { unsafe { core::arch::asm!("fldenv [{}]", in(reg) e.as_ptr(), options(nostack)) } }

export! {
    pub extern "C" fn fetestexcept(mask: c_int) -> c_int {
        ((mxcsr() as c_int | x87_status() as c_int) & mask & FE_ALL_EXCEPT) as c_int
    }
    pub extern "C" fn feclearexcept(mask: c_int) -> c_int {
        let m = mask & FE_ALL_EXCEPT;
        set_mxcsr(mxcsr() & !(m as u32));
        let mut e = x87_env();
        let sw = u16::from_le_bytes([e[4], e[5]]) & !(m as u16);
        e[4..6].copy_from_slice(&sw.to_le_bytes());
        set_x87_env(&e);
        0
    }
    pub extern "C" fn feraiseexcept(mask: c_int) -> c_int {
        set_mxcsr(mxcsr() | (mask & FE_ALL_EXCEPT) as u32);
        0
    }
    pub extern "C" fn fegetround() -> c_int { (mxcsr() >> 3) as c_int & ROUND_MASK }
    pub extern "C" fn fesetround(mode: c_int) -> c_int {
        if mode & !ROUND_MASK != 0 { return -1; }
        set_mxcsr((mxcsr() & !0x6000) | (mode as u32) << 3);
        let mut e = x87_env();
        let cw = (u16::from_le_bytes([e[0], e[1]]) & !(ROUND_MASK as u16)) | mode as u16;
        e[0..2].copy_from_slice(&cw.to_le_bytes());
        set_x87_env(&e);
        0
    }
    pub unsafe extern "C" fn fegetenv(env: *mut fenv_t) -> c_int {
        unsafe { *env = fenv_t { x87: x87_env(), mxcsr: mxcsr() } };
        0
    }
    /// FE_DFL_ENV is `(const fenv_t *)-1`: round to nearest, all exceptions masked, no flags.
    pub unsafe extern "C" fn fesetenv(env: *const fenv_t) -> c_int {
        if env as isize == -1 {
            let mut e = x87_env();
            e[0..2].copy_from_slice(&0x037fu16.to_le_bytes());
            e[4..6].copy_from_slice(&0u16.to_le_bytes());
            set_x87_env(&e);
            set_mxcsr(0x1f80);
        } else {
            unsafe { set_x87_env(&(*env).x87); set_mxcsr((*env).mxcsr) };
        }
        0
    }
    pub unsafe extern "C" fn feholdexcept(env: *mut fenv_t) -> c_int {
        unsafe { fegetenv(env) };
        feclearexcept(FE_ALL_EXCEPT);
        0
    }
    pub unsafe extern "C" fn feupdateenv(env: *const fenv_t) -> c_int {
        let raised = fetestexcept(FE_ALL_EXCEPT);
        unsafe { fesetenv(env) };
        feraiseexcept(raised);
        0
    }
    pub unsafe extern "C" fn fegetexceptflag(out: *mut u16, mask: c_int) -> c_int {
        unsafe { *out = fetestexcept(mask) as u16 };
        0
    }
    pub unsafe extern "C" fn fesetexceptflag(flags: *const u16, mask: c_int) -> c_int {
        let m = mask & FE_ALL_EXCEPT;
        feclearexcept(m);
        feraiseexcept(unsafe { *flags } as c_int & m);
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounding_and_flags() {
        assert_eq!(fegetround(), 0);
        assert_eq!(fesetround(0xc00), 0);
        assert_eq!(fegetround(), 0xc00);
        assert_eq!(nearbyint(core::hint::black_box(2.7)), 2.0, "toward zero");
        assert_eq!(fesetround(0), 0);
        feclearexcept(FE_ALL_EXCEPT);
        assert_eq!(fetestexcept(FE_ALL_EXCEPT), 0);
        let z = core::hint::black_box(0.0f64);
        let _ = core::hint::black_box(1.0 / z);
        assert_eq!(fetestexcept(4), 4, "division by zero is flagged");
        let mut env = fenv_t { x87: [0; 28], mxcsr: 0 };
        unsafe { feholdexcept(&mut env) };
        assert_eq!(fetestexcept(FE_ALL_EXCEPT), 0);
        unsafe { feupdateenv(&env) };
        assert_eq!(fetestexcept(4), 4);
        feclearexcept(FE_ALL_EXCEPT);
        assert_eq!(core::mem::size_of::<fenv_t>(), 32);
    }

    #[test]
    fn extra_maths() {
        let mut q = 0;
        let r = unsafe { remquo(10.0, 3.0, &mut q) };
        assert_eq!((r, q & 7), (1.0, 3));
        assert_eq!(logb(8.0), 3.0);
        assert_eq!(ilogb(0.75), -1);
        assert_eq!(exp10(2.0), 100.0);
        assert!(nan(core::ptr::null()).is_nan());
        assert_eq!(significand(12.0), 1.5);
    }
}
