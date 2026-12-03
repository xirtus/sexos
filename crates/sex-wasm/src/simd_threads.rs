// SPDX-License-Identifier: GPL-3.0-only
//! Wasm `v128` SIMD128 lane kernels and shared-memory `memory.atomic.wait32` /
//! `memory.atomic.notify` futex wait-queue primitives (`#![no_std]` + `alloc`).
//!
//! All SIMD operations follow the WebAssembly SIMD128 specification, including:
//! - Canonical quiet NaN propagation for `f32x4` arithmetic, `min`, `max`, `sqrt`, `fma`, and `dot`
//! - Signed-zero tie-breaking for `f32x4.min` (`-0.0`) and `f32x4.max` (`+0.0`)
//! - Bit-exact IEEE-754 round-to-nearest-even `f32` `sqrt` and single-rounding `fma` without `std`
//! - Shift-count masking modulo 32 for `i32x4.shl` and `i32x4.shr_s`
//! - Out-of-range index zeroing for `u8x16.swizzle`, unsigned saturation for `add_sat` / `sub_sat`,
//!   and rounding average `((a + b + 1) >> 1)` for `u8x16.avgr`
//! - Widening multiply `i16x8.extmul_{low,high}_i8x16_{s,u}` and saturating Q15 fixed-point
//!   rounding multiply `i16x8.q15mulr_sat` (including `-32768 * -32768 -> 32767`)
//!
//! [`AtomicWaitTable`] provides a lock-protected FIFO waiter queue per 4-byte aligned linear
//! memory address for `memory.atomic.wait32` and `memory.atomic.notify`, supporting both
//! blocking multi-threaded waits and non-blocking cooperative/scheduler-driven polling.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::sync::Arc;
use core::cell::UnsafeCell;
use core::hint::spin_loop;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, AtomicU8, Ordering};

/// Canonical quiet NaN bit pattern for `f32` in WebAssembly (`0x7fc0_0000`).
pub const CANONICAL_F32_NAN_BITS: u32 = 0x7fc0_0000;

#[inline]
fn canonical_f32_nan() -> f32 {
    f32::from_bits(CANONICAL_F32_NAN_BITS)
}

#[inline]
fn canonicalize_f32(x: f32) -> f32 {
    if x.is_nan() {
        canonical_f32_nan()
    } else {
        x
    }
}

/// Exact IEEE-754 round-to-nearest-even `f32` square root in pure `#![no_std]` Rust.
///
/// Matches WebAssembly `f32.sqrt` / `f32x4.sqrt` semantics:
/// - `sqrt(NaN)` -> canonical quiet NaN
/// - `sqrt(±0.0)` -> `±0.0` (sign preserved)
/// - `sqrt(x < 0.0)` -> canonical quiet NaN
/// - `sqrt(+inf)` -> `+inf`
/// - Finite positive `x` (normal or subnormal) -> correctly rounded `f32`.
pub fn f32_sqrt(x: f32) -> f32 {
    if x.is_nan() {
        return canonical_f32_nan();
    }
    let bits = x.to_bits();
    // Preserve sign of +0.0 and -0.0.
    if (bits & 0x7fff_ffff) == 0 {
        return x;
    }
    // Any negative non-zero value (including -inf) yields NaN.
    if (bits & 0x8000_0000) != 0 {
        return canonical_f32_nan();
    }
    // +inf -> +inf.
    if bits == 0x7f80_0000 {
        return x;
    }

    let mut ix = bits as i32;
    let mut m = ix >> 23;
    if m == 0 {
        // Subnormal: effective biased exponent is 1 before normalization.
        m = 1;
        while (ix & 0x0080_0000) == 0 {
            ix <<= 1;
            m -= 1;
        }
    }
    // Unbias exponent.
    m -= 127;
    ix = (ix & 0x007f_ffff) | 0x0080_0000;
    if (m & 1) != 0 {
        ix <<= 1;
    }
    m >>= 1;

    // Bit-by-bit square root producing 25 bits (24 significand + 1 round bit)
    // with exact non-zero remainder in `ix` acting as the sticky bit.
    ix <<= 1;
    let mut q: i32 = 0;
    let mut s: i32 = 0;
    let mut r: i32 = 0x0100_0000;
    while r != 0 {
        let t = s + r;
        if t <= ix {
            s = t + r;
            ix -= t;
            q += r;
        }
        ix <<= 1;
        r >>= 1;
    }

    // Round to nearest, ties to even.
    let round_bit = q & 1;
    let sticky = ix != 0;
    let mut mant = q >> 1;
    if round_bit != 0 && (sticky || (mant & 1) != 0) {
        mant += 1;
    }

    // Reassemble biased exponent + mantissa (any mantissa carry into bit 24
    // naturally increments the biased exponent by 1).
    let biased_exp = m + 127;
    let out_bits = ((biased_exp << 23) + (mant - 0x0080_0000)) as u32;
    f32::from_bits(out_bits)
}

/// Exact IEEE-754 single-rounding `f32` fused multiply-add (`a * b + c`) in pure `#![no_std]` Rust.
///
/// Uses exact `f64` product (24 + 24 = 48 <= 53 bits) combined with Dekker/Knuth `TwoSum`
/// and Boldo-Melquiond round-to-odd in `f64` to eliminate double rounding when narrowing to `f32`.
pub fn f32_fma(a: f32, b: f32, c: f32) -> f32 {
    if a.is_nan() || b.is_nan() || c.is_nan() {
        return canonical_f32_nan();
    }
    if a.is_infinite() || b.is_infinite() || c.is_infinite() {
        return canonicalize_f32(((a as f64) * (b as f64) + (c as f64)) as f32);
    }

    let p = (a as f64) * (b as f64);
    let cd = c as f64;

    // Exact signed-zero rule: (-0.0) + (-0.0) = -0.0, otherwise +0.0.
    if p == 0.0 && cd == 0.0 {
        return (p + cd) as f32;
    }

    // Error-free transformation (TwoSum): s + err == p + cd exactly.
    let mut s = p + cd;
    let v = s - p;
    let err = (p - (s - v)) + (cd - v);

    // Round-to-odd in f64 ensures casting `s as f32` has zero double-rounding error.
    if err != 0.0 && s != 0.0 && s.is_finite() {
        let bits = s.to_bits();
        if (bits & 1) == 0 {
            if (err > 0.0) == (s > 0.0) {
                s = f64::from_bits(bits + 1);
            } else {
                s = f64::from_bits(bits - 1);
            }
        }
    }

    canonicalize_f32(s as f32)
}

/// Exact Wasm `f32.min` / `f32x4.min` lane semantics.
///
/// Unlike Rust's `f32::min`, Wasm propagates NaN (returning canonical NaN if either operand
/// is NaN) and breaks the `±0.0` tie in favor of `-0.0`.
#[inline]
pub fn wasm_f32_min(a: f32, b: f32) -> f32 {
    if a.is_nan() || b.is_nan() {
        return canonical_f32_nan();
    }
    if a == 0.0 && b == 0.0 {
        return if a.is_sign_negative() || b.is_sign_negative() {
            -0.0
        } else {
            0.0
        };
    }
    if a < b { a } else { b }
}

/// Exact Wasm `f32.max` / `f32x4.max` lane semantics.
///
/// Unlike Rust's `f32::max`, Wasm propagates NaN (returning canonical NaN if either operand
/// is NaN) and breaks the `±0.0` tie in favor of `+0.0`.
#[inline]
pub fn wasm_f32_max(a: f32, b: f32) -> f32 {
    if a.is_nan() || b.is_nan() {
        return canonical_f32_nan();
    }
    if a == 0.0 && b == 0.0 {
        return if a.is_sign_positive() || b.is_sign_positive() {
            0.0
        } else {
            -0.0
        };
    }
    if a > b { a } else { b }
}

/// 128-bit WebAssembly `v128` SIMD value in little-endian lane order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C, align(16))]
pub struct V128(pub [u8; 16]);

impl V128 {
    pub const ZERO: Self = Self([0u8; 16]);

    #[inline]
    pub const fn from_bytes(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }

    #[inline]
    pub const fn to_bytes(self) -> [u8; 16] {
        self.0
    }

    #[inline]
    pub const fn from_u128(v: u128) -> Self {
        Self(v.to_le_bytes())
    }

    #[inline]
    pub const fn to_u128(self) -> u128 {
        u128::from_le_bytes(self.0)
    }

    // --- Lane conversions ---

    #[inline]
    pub const fn from_u8x16(lanes: [u8; 16]) -> Self {
        Self(lanes)
    }

    #[inline]
    pub const fn to_u8x16(self) -> [u8; 16] {
        self.0
    }

    #[inline]
    pub fn from_i8x16(lanes: [i8; 16]) -> Self {
        let mut out = [0u8; 16];
        for i in 0..16 {
            out[i] = lanes[i] as u8;
        }
        Self(out)
    }

    #[inline]
    pub fn to_i8x16(self) -> [i8; 16] {
        let mut out = [0i8; 16];
        for i in 0..16 {
            out[i] = self.0[i] as i8;
        }
        out
    }

    #[inline]
    pub fn from_i16x8(lanes: [i16; 8]) -> Self {
        let mut out = [0u8; 16];
        for i in 0..8 {
            let b = lanes[i].to_le_bytes();
            out[i * 2] = b[0];
            out[i * 2 + 1] = b[1];
        }
        Self(out)
    }

    #[inline]
    pub fn to_i16x8(self) -> [i16; 8] {
        let mut out = [0i16; 8];
        for i in 0..8 {
            out[i] = i16::from_le_bytes([self.0[i * 2], self.0[i * 2 + 1]]);
        }
        out
    }

    #[inline]
    pub fn from_u16x8(lanes: [u16; 8]) -> Self {
        let mut out = [0u8; 16];
        for i in 0..8 {
            let b = lanes[i].to_le_bytes();
            out[i * 2] = b[0];
            out[i * 2 + 1] = b[1];
        }
        Self(out)
    }

    #[inline]
    pub fn to_u16x8(self) -> [u16; 8] {
        let mut out = [0u16; 8];
        for i in 0..8 {
            out[i] = u16::from_le_bytes([self.0[i * 2], self.0[i * 2 + 1]]);
        }
        out
    }

    #[inline]
    pub fn from_i32x4(lanes: [i32; 4]) -> Self {
        let mut out = [0u8; 16];
        for i in 0..4 {
            let b = lanes[i].to_le_bytes();
            out[i * 4..i * 4 + 4].copy_from_slice(&b);
        }
        Self(out)
    }

    #[inline]
    pub fn to_i32x4(self) -> [i32; 4] {
        let mut out = [0i32; 4];
        for i in 0..4 {
            out[i] = i32::from_le_bytes([
                self.0[i * 4],
                self.0[i * 4 + 1],
                self.0[i * 4 + 2],
                self.0[i * 4 + 3],
            ]);
        }
        out
    }

    #[inline]
    pub fn from_u32x4(lanes: [u32; 4]) -> Self {
        let mut out = [0u8; 16];
        for i in 0..4 {
            let b = lanes[i].to_le_bytes();
            out[i * 4..i * 4 + 4].copy_from_slice(&b);
        }
        Self(out)
    }

    #[inline]
    pub fn to_u32x4(self) -> [u32; 4] {
        let mut out = [0u32; 4];
        for i in 0..4 {
            out[i] = u32::from_le_bytes([
                self.0[i * 4],
                self.0[i * 4 + 1],
                self.0[i * 4 + 2],
                self.0[i * 4 + 3],
            ]);
        }
        out
    }

    #[inline]
    pub fn from_f32x4(lanes: [f32; 4]) -> Self {
        Self::from_u32x4([
            lanes[0].to_bits(),
            lanes[1].to_bits(),
            lanes[2].to_bits(),
            lanes[3].to_bits(),
        ])
    }

    #[inline]
    pub fn to_f32x4(self) -> [f32; 4] {
        let bits = self.to_u32x4();
        [
            f32::from_bits(bits[0]),
            f32::from_bits(bits[1]),
            f32::from_bits(bits[2]),
            f32::from_bits(bits[3]),
        ]
    }

    // --- Bitwise v128 operations ---

    #[inline]
    pub fn v128_and(self, rhs: Self) -> Self {
        Self::from_u128(self.to_u128() & rhs.to_u128())
    }

    #[inline]
    pub fn v128_or(self, rhs: Self) -> Self {
        Self::from_u128(self.to_u128() | rhs.to_u128())
    }

    #[inline]
    pub fn v128_xor(self, rhs: Self) -> Self {
        Self::from_u128(self.to_u128() ^ rhs.to_u128())
    }

    #[inline]
    pub fn v128_not(self) -> Self {
        Self::from_u128(!self.to_u128())
    }

    /// Wasm `v128.bitselect(v1, v2, mask)`: for each bit, selects from `self` (`v1`)
    /// where `mask` is 1, and from `other` (`v2`) where `mask` is 0.
    #[inline]
    pub fn bitselect(self, other: Self, mask: Self) -> Self {
        let m = mask.to_u128();
        Self::from_u128((self.to_u128() & m) | (other.to_u128() & !m))
    }

    // =========================================================================
    // f32x4 lane kernels
    // =========================================================================

    /// `f32x4.splat(v)`: broadcasts `v` across all 4 `f32` lanes.
    #[inline]
    pub fn f32x4_splat(v: f32) -> Self {
        Self::from_f32x4([v, v, v, v])
    }

    /// `f32x4.add`: lane-wise IEEE-754 addition with canonical NaN propagation.
    #[inline]
    pub fn f32x4_add(self, rhs: Self) -> Self {
        let a = self.to_f32x4();
        let b = rhs.to_f32x4();
        Self::from_f32x4([
            canonicalize_f32(a[0] + b[0]),
            canonicalize_f32(a[1] + b[1]),
            canonicalize_f32(a[2] + b[2]),
            canonicalize_f32(a[3] + b[3]),
        ])
    }

    /// `f32x4.sub`: lane-wise IEEE-754 subtraction with canonical NaN propagation.
    #[inline]
    pub fn f32x4_sub(self, rhs: Self) -> Self {
        let a = self.to_f32x4();
        let b = rhs.to_f32x4();
        Self::from_f32x4([
            canonicalize_f32(a[0] - b[0]),
            canonicalize_f32(a[1] - b[1]),
            canonicalize_f32(a[2] - b[2]),
            canonicalize_f32(a[3] - b[3]),
        ])
    }

    /// `f32x4.mul`: lane-wise IEEE-754 multiplication with canonical NaN propagation.
    #[inline]
    pub fn f32x4_mul(self, rhs: Self) -> Self {
        let a = self.to_f32x4();
        let b = rhs.to_f32x4();
        Self::from_f32x4([
            canonicalize_f32(a[0] * b[0]),
            canonicalize_f32(a[1] * b[1]),
            canonicalize_f32(a[2] * b[2]),
            canonicalize_f32(a[3] * b[3]),
        ])
    }

    /// `f32x4.div`: lane-wise IEEE-754 division with canonical NaN propagation.
    #[inline]
    pub fn f32x4_div(self, rhs: Self) -> Self {
        let a = self.to_f32x4();
        let b = rhs.to_f32x4();
        Self::from_f32x4([
            canonicalize_f32(a[0] / b[0]),
            canonicalize_f32(a[1] / b[1]),
            canonicalize_f32(a[2] / b[2]),
            canonicalize_f32(a[3] / b[3]),
        ])
    }

    /// `f32x4.min`: lane-wise Wasm minimum (NaN-propagating, `-0.0 < +0.0`).
    #[inline]
    pub fn f32x4_min(self, rhs: Self) -> Self {
        let a = self.to_f32x4();
        let b = rhs.to_f32x4();
        Self::from_f32x4([
            wasm_f32_min(a[0], b[0]),
            wasm_f32_min(a[1], b[1]),
            wasm_f32_min(a[2], b[2]),
            wasm_f32_min(a[3], b[3]),
        ])
    }

    /// `f32x4.max`: lane-wise Wasm maximum (NaN-propagating, `+0.0 > -0.0`).
    #[inline]
    pub fn f32x4_max(self, rhs: Self) -> Self {
        let a = self.to_f32x4();
        let b = rhs.to_f32x4();
        Self::from_f32x4([
            wasm_f32_max(a[0], b[0]),
            wasm_f32_max(a[1], b[1]),
            wasm_f32_max(a[2], b[2]),
            wasm_f32_max(a[3], b[3]),
        ])
    }

    /// `f32x4.sqrt`: lane-wise exact IEEE-754 square root.
    #[inline]
    pub fn f32x4_sqrt(self) -> Self {
        let a = self.to_f32x4();
        Self::from_f32x4([
            f32_sqrt(a[0]),
            f32_sqrt(a[1]),
            f32_sqrt(a[2]),
            f32_sqrt(a[3]),
        ])
    }

    /// `f32x4.fma` (`self * b + c`): lane-wise single-rounding fused multiply-add.
    #[inline]
    pub fn f32x4_fma(self, b: Self, c: Self) -> Self {
        let va = self.to_f32x4();
        let vb = b.to_f32x4();
        let vc = c.to_f32x4();
        Self::from_f32x4([
            f32_fma(va[0], vb[0], vc[0]),
            f32_fma(va[1], vb[1], vc[1]),
            f32_fma(va[2], vb[2], vc[2]),
            f32_fma(va[3], vb[3], vc[3]),
        ])
    }

    /// 4-lane `f32x4` dot product `a[0]*b[0] + a[1]*b[1] + a[2]*b[2] + a[3]*b[3]`.
    #[inline]
    pub fn f32x4_dot(self, rhs: Self) -> f32 {
        let a = self.to_f32x4();
        let b = rhs.to_f32x4();
        let sum = ((a[0] * b[0]) + (a[1] * b[1])) + ((a[2] * b[2]) + (a[3] * b[3]));
        canonicalize_f32(sum)
    }

    // =========================================================================
    // i32x4 lane kernels
    // =========================================================================

    /// `i32x4.splat(v)`: broadcasts `v` across all 4 `i32` lanes.
    #[inline]
    pub fn i32x4_splat(v: i32) -> Self {
        Self::from_i32x4([v, v, v, v])
    }

    /// `i32x4.add`: lane-wise wrapping 32-bit integer addition.
    #[inline]
    pub fn i32x4_add(self, rhs: Self) -> Self {
        let a = self.to_i32x4();
        let b = rhs.to_i32x4();
        Self::from_i32x4([
            a[0].wrapping_add(b[0]),
            a[1].wrapping_add(b[1]),
            a[2].wrapping_add(b[2]),
            a[3].wrapping_add(b[3]),
        ])
    }

    /// `i32x4.sub`: lane-wise wrapping 32-bit integer subtraction.
    #[inline]
    pub fn i32x4_sub(self, rhs: Self) -> Self {
        let a = self.to_i32x4();
        let b = rhs.to_i32x4();
        Self::from_i32x4([
            a[0].wrapping_sub(b[0]),
            a[1].wrapping_sub(b[1]),
            a[2].wrapping_sub(b[2]),
            a[3].wrapping_sub(b[3]),
        ])
    }

    /// `i32x4.mul`: lane-wise wrapping 32-bit integer multiplication.
    #[inline]
    pub fn i32x4_mul(self, rhs: Self) -> Self {
        let a = self.to_i32x4();
        let b = rhs.to_i32x4();
        Self::from_i32x4([
            a[0].wrapping_mul(b[0]),
            a[1].wrapping_mul(b[1]),
            a[2].wrapping_mul(b[2]),
            a[3].wrapping_mul(b[3]),
        ])
    }

    /// `i32x4.shl`: lane-wise shift left with shift count masked modulo 32.
    #[inline]
    pub fn i32x4_shl(self, shift: u32) -> Self {
        let a = self.to_i32x4();
        let s = shift & 31;
        Self::from_i32x4([
            a[0].wrapping_shl(s),
            a[1].wrapping_shl(s),
            a[2].wrapping_shl(s),
            a[3].wrapping_shl(s),
        ])
    }

    /// `i32x4.shr_s`: lane-wise arithmetic (sign-extending) shift right with shift count masked modulo 32.
    #[inline]
    pub fn i32x4_shr_s(self, shift: u32) -> Self {
        let a = self.to_i32x4();
        let s = shift & 31;
        Self::from_i32x4([
            a[0].wrapping_shr(s),
            a[1].wrapping_shr(s),
            a[2].wrapping_shr(s),
            a[3].wrapping_shr(s),
        ])
    }

    /// `i32x4.shr_u`: lane-wise logical (zero-filling) shift right with shift count masked modulo 32.
    #[inline]
    pub fn i32x4_shr_u(self, shift: u32) -> Self {
        let a = self.to_u32x4();
        let s = shift & 31;
        Self::from_u32x4([
            a[0].wrapping_shr(s),
            a[1].wrapping_shr(s),
            a[2].wrapping_shr(s),
            a[3].wrapping_shr(s),
        ])
    }

    /// `v128.bitselect` alias on `i32x4` lanes: `(self & mask) | (other & !mask)`.
    #[inline]
    pub fn i32x4_bitselect(self, other: Self, mask: Self) -> Self {
        self.bitselect(other, mask)
    }

    // =========================================================================
    // u8x16 lane kernels
    // =========================================================================

    /// `i8x16.splat(v)`: broadcasts `v` across all 16 byte lanes.
    #[inline]
    pub const fn u8x16_splat(v: u8) -> Self {
        Self([v; 16])
    }

    /// `i8x16.swizzle(self, indices)`: selects byte `self[indices[i]]` if `indices[i] < 16`,
    /// otherwise writes `0` (exact Wasm SIMD128 out-of-range zeroing semantics).
    #[inline]
    pub fn u8x16_swizzle(self, indices: Self) -> Self {
        let mut out = [0u8; 16];
        for i in 0..16 {
            let idx = indices.0[i];
            out[i] = if idx < 16 { self.0[idx as usize] } else { 0 };
        }
        Self(out)
    }

    /// `i8x16.add_sat_u`: lane-wise unsigned saturating addition (clamped at `255`).
    #[inline]
    pub fn u8x16_add_sat(self, rhs: Self) -> Self {
        let mut out = [0u8; 16];
        for i in 0..16 {
            out[i] = self.0[i].saturating_add(rhs.0[i]);
        }
        Self(out)
    }

    /// `i8x16.sub_sat_u`: lane-wise unsigned saturating subtraction (clamped at `0`).
    #[inline]
    pub fn u8x16_sub_sat(self, rhs: Self) -> Self {
        let mut out = [0u8; 16];
        for i in 0..16 {
            out[i] = self.0[i].saturating_sub(rhs.0[i]);
        }
        Self(out)
    }

    /// `i8x16.avgr_u`: lane-wise unsigned rounding average `((a as u16 + b as u16 + 1) >> 1) as u8`.
    #[inline]
    pub fn u8x16_avgr(self, rhs: Self) -> Self {
        let mut out = [0u8; 16];
        for i in 0..16 {
            out[i] = ((self.0[i] as u16 + rhs.0[i] as u16 + 1) >> 1) as u8;
        }
        Self(out)
    }

    // =========================================================================
    // i16x8 lane kernels
    // =========================================================================

    /// `i16x8.splat(v)`: broadcasts `v` across all 8 `i16` lanes.
    #[inline]
    pub fn i16x8_splat(v: i16) -> Self {
        Self::from_i16x8([v; 8])
    }

    /// `i16x8.extmul_low_i8x16_s`: widens low 8 signed `i8` lanes to `i16` and multiplies.
    #[inline]
    pub fn i16x8_extmul_low_s(self, rhs: Self) -> Self {
        let a = self.to_i8x16();
        let b = rhs.to_i8x16();
        let mut out = [0i16; 8];
        for i in 0..8 {
            out[i] = (a[i] as i16) * (b[i] as i16);
        }
        Self::from_i16x8(out)
    }

    /// `i16x8.extmul_high_i8x16_s`: widens high 8 signed `i8` lanes to `i16` and multiplies.
    #[inline]
    pub fn i16x8_extmul_high_s(self, rhs: Self) -> Self {
        let a = self.to_i8x16();
        let b = rhs.to_i8x16();
        let mut out = [0i16; 8];
        for i in 0..8 {
            out[i] = (a[i + 8] as i16) * (b[i + 8] as i16);
        }
        Self::from_i16x8(out)
    }

    /// `i16x8.extmul_low_i8x16_u`: widens low 8 unsigned `u8` lanes to `u16` and multiplies.
    #[inline]
    pub fn i16x8_extmul_low_u(self, rhs: Self) -> Self {
        let mut out = [0u16; 8];
        for i in 0..8 {
            out[i] = (self.0[i] as u16) * (rhs.0[i] as u16);
        }
        Self::from_u16x8(out)
    }

    /// `i16x8.extmul_high_i8x16_u`: widens high 8 unsigned `u8` lanes to `u16` and multiplies.
    #[inline]
    pub fn i16x8_extmul_high_u(self, rhs: Self) -> Self {
        let mut out = [0u16; 8];
        for i in 0..8 {
            out[i] = (self.0[i + 8] as u16) * (rhs.0[i + 8] as u16);
        }
        Self::from_u16x8(out)
    }

    /// `i16x8.q15mulr_sat_s`: saturating Q15 fixed-point rounding multiply.
    ///
    /// Computes `clamp(((a as i32 * b as i32) + 0x4000) >> 15, i16::MIN, i16::MAX)`.
    /// Notably, `(-32768, -32768)` saturates to `32767` (`i16::MAX`).
    #[inline]
    pub fn i16x8_q15mulr_sat(self, rhs: Self) -> Self {
        let a = self.to_i16x8();
        let b = rhs.to_i16x8();
        let mut out = [0i16; 8];
        for i in 0..8 {
            let prod = ((a[i] as i32) * (b[i] as i32) + 0x4000) >> 15;
            out[i] = prod.clamp(i16::MIN as i32, i16::MAX as i32) as i16;
        }
        Self::from_i16x8(out)
    }
}

// =============================================================================
// Wasm Threads: AtomicWaitTable (memory.atomic.wait32 / memory.atomic.notify)
// =============================================================================

/// Result of `memory.atomic.wait32` (matches Wasm Threads return codes 0, 1, 2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
pub enum WaitResult {
    /// Woken by `memory.atomic.notify` (`0`).
    Ok = 0,
    /// Value at `addr` did not equal `expected` (`1`).
    NotEqual = 1,
    /// Timed out before being notified (`2`).
    TimedOut = 2,
}

impl WaitResult {
    /// Returns the Wasm `i32` encoding (`0` = Ok, `1` = NotEqual, `2` = TimedOut).
    #[inline]
    pub const fn as_i32(self) -> i32 {
        self as i32
    }
}

/// Trap conditions for `memory.atomic.wait32` / `memory.atomic.notify` over linear memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AtomicError {
    /// Address is not aligned to the operand size (4 bytes for `wait32` / `notify`).
    Unaligned,
    /// Address range `[addr, addr + 4)` exceeds linear memory bounds.
    OutOfBounds,
}

/// Minimal `#![no_std]` spinlock protecting the wait-table queues across threads/cores.
struct SpinLock<T> {
    locked: AtomicBool,
    data: UnsafeCell<T>,
}

unsafe impl<T: Send> Send for SpinLock<T> {}
unsafe impl<T: Send> Sync for SpinLock<T> {}

impl<T> SpinLock<T> {
    const fn new(data: T) -> Self {
        Self {
            locked: AtomicBool::new(false),
            data: UnsafeCell::new(data),
        }
    }

    fn lock(&self) -> SpinGuard<'_, T> {
        while self
            .locked
            .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            while self.locked.load(Ordering::Relaxed) {
                spin_loop();
            }
        }
        SpinGuard { lock: self }
    }
}

struct SpinGuard<'a, T> {
    lock: &'a SpinLock<T>,
}

impl<T> Deref for SpinGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        unsafe { &*self.lock.data.get() }
    }
}

impl<T> DerefMut for SpinGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        unsafe { &mut *self.lock.data.get() }
    }
}

impl<T> Drop for SpinGuard<'_, T> {
    fn drop(&mut self) {
        self.lock.locked.store(false, Ordering::Release);
    }
}

const STATE_WAITING: u8 = 0;
const STATE_NOTIFIED: u8 = 1;
const STATE_TIMED_OUT: u8 = 2;

struct WaiterEntry {
    id: u64,
    state: Arc<AtomicU8>,
}

/// Handle representing a waiter registered via [`AtomicWaitTable::begin_wait32`].
#[derive(Clone, Debug)]
pub struct WaitToken {
    id: u64,
    addr: u32,
    state: Arc<AtomicU8>,
    deadline_ns: Option<u64>,
}

impl WaitToken {
    /// Returns the linear memory address this waiter is parked on.
    #[inline]
    pub const fn addr(&self) -> u32 {
        self.addr
    }

    /// Returns the absolute nanosecond deadline, or `None` for an infinite wait.
    #[inline]
    pub const fn deadline_ns(&self) -> Option<u64> {
        self.deadline_ns
    }
}

/// Immediate outcome of [`AtomicWaitTable::begin_wait32`].
#[derive(Clone, Debug)]
pub enum WaitBegin {
    /// Value at `addr` differed from `expected`; waiter was not enqueued.
    NotEqual,
    /// `timeout_ns == 0`; waiter was not enqueued.
    TimedOut,
    /// Waiter is now enqueued in FIFO order at `addr`.
    Waiting(WaitToken),
}

/// Shared-memory futex wait-queue table for WebAssembly Threads (`memory.atomic.wait32`
/// and `memory.atomic.notify`).
///
/// Each 4-byte aligned linear memory address maintains a strict FIFO queue of waiting
/// threads. The table is `Send + Sync` and `#![no_std]`-compatible, allowing both:
/// - **Blocking waits** ([`Self::wait32`], [`Self::wait32_in_memory`]) for multi-threaded
///   Wasm execution where the check-and-enqueue is atomic with respect to [`Self::notify`].
/// - **Cooperative / polled waits** ([`Self::begin_wait32`], [`Self::poll_wait`]) for
///   single-threaded schedulers and deterministic testing.
pub struct AtomicWaitTable {
    next_id: AtomicU64,
    queues: SpinLock<BTreeMap<u32, VecDeque<WaiterEntry>>>,
}

impl Default for AtomicWaitTable {
    fn default() -> Self {
        Self::new()
    }
}

impl AtomicWaitTable {
    /// Creates an empty wait table.
    pub const fn new() -> Self {
        Self {
            next_id: AtomicU64::new(1),
            queues: SpinLock::new(BTreeMap::new()),
        }
    }

    #[inline]
    fn compute_deadline(timeout_ns: i64, now_ns: u64) -> Option<u64> {
        if timeout_ns < 0 {
            None
        } else {
            Some(now_ns.saturating_add(timeout_ns as u64))
        }
    }

    /// Non-blocking first half of `memory.atomic.wait32` for cooperative schedulers.
    ///
    /// Atomically compares `current == expected` under the table lock:
    /// - If `current != expected`, returns [`WaitBegin::NotEqual`].
    /// - If `timeout_ns == 0`, returns [`WaitBegin::TimedOut`].
    /// - Otherwise enqueues a FIFO waiter at `addr` and returns [`WaitBegin::Waiting`].
    pub fn begin_wait32(
        &self,
        addr: u32,
        current: i32,
        expected: i32,
        timeout_ns: i64,
        now_ns: u64,
    ) -> WaitBegin {
        let mut queues = self.queues.lock();
        if current != expected {
            return WaitBegin::NotEqual;
        }
        if timeout_ns == 0 {
            return WaitBegin::TimedOut;
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let state = Arc::new(AtomicU8::new(STATE_WAITING));
        let deadline_ns = Self::compute_deadline(timeout_ns, now_ns);
        queues.entry(addr).or_default().push_back(WaiterEntry {
            id,
            state: Arc::clone(&state),
        });
        WaitBegin::Waiting(WaitToken {
            id,
            addr,
            state,
            deadline_ns,
        })
    }

    /// Polls a previously registered [`WaitToken`] at timestamp `now_ns`.
    ///
    /// Returns:
    /// - `Some(WaitResult::Ok)` if woken by [`Self::notify`].
    /// - `Some(WaitResult::TimedOut)` if `now_ns >= deadline_ns` (and removes the waiter).
    /// - `None` if still waiting.
    pub fn poll_wait(&self, token: &WaitToken, now_ns: u64) -> Option<WaitResult> {
        match token.state.load(Ordering::Acquire) {
            STATE_NOTIFIED => return Some(WaitResult::Ok),
            STATE_TIMED_OUT => return Some(WaitResult::TimedOut),
            _ => {}
        }
        if let Some(deadline) = token.deadline_ns {
            if now_ns >= deadline {
                return match token.state.compare_exchange(
                    STATE_WAITING,
                    STATE_TIMED_OUT,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                ) {
                    Ok(_) => {
                        self.remove_waiter(token.addr, token.id);
                        Some(WaitResult::TimedOut)
                    }
                    Err(STATE_NOTIFIED) => Some(WaitResult::Ok),
                    Err(_) => Some(WaitResult::TimedOut),
                };
            }
        }
        None
    }

    /// Cancels an active waiter (if not already notified) and removes it from its queue.
    pub fn cancel_wait(&self, token: &WaitToken) {
        let _ = token.state.compare_exchange(
            STATE_WAITING,
            STATE_TIMED_OUT,
            Ordering::AcqRel,
            Ordering::Relaxed,
        );
        self.remove_waiter(token.addr, token.id);
    }

    fn remove_waiter(&self, addr: u32, id: u64) {
        let mut queues = self.queues.lock();
        if let Some(q) = queues.get_mut(&addr) {
            if let Some(pos) = q.iter().position(|w| w.id == id) {
                q.remove(pos);
            }
            if q.is_empty() {
                queues.remove(&addr);
            }
        }
    }

    /// Blocking `memory.atomic.wait32(addr, expected, timeout_ns)` against an [`AtomicI32`]
    /// word at linear address `addr`.
    ///
    /// The load of `*word` and enqueue into `addr`'s FIFO queue occur under the table lock,
    /// preventing lost wakeups against concurrent [`Self::notify`] calls.
    /// - `timeout_ns < 0`: wait indefinitely until notified.
    /// - `timeout_ns == 0`: check equality; return `NotEqual` or `TimedOut` immediately.
    /// - `timeout_ns > 0`: wait until notified or `now_ns() >= start_ns + timeout_ns`.
    pub fn wait32(
        &self,
        word: &AtomicI32,
        addr: u32,
        expected: i32,
        timeout_ns: i64,
        now_ns: impl Fn() -> u64,
    ) -> WaitResult {
        let token = {
            let mut queues = self.queues.lock();
            let current = word.load(Ordering::SeqCst);
            if current != expected {
                return WaitResult::NotEqual;
            }
            if timeout_ns == 0 {
                return WaitResult::TimedOut;
            }
            let id = self.next_id.fetch_add(1, Ordering::Relaxed);
            let state = Arc::new(AtomicU8::new(STATE_WAITING));
            let deadline_ns = if timeout_ns < 0 {
                None
            } else {
                Some(now_ns().saturating_add(timeout_ns as u64))
            };
            queues.entry(addr).or_default().push_back(WaiterEntry {
                id,
                state: Arc::clone(&state),
            });
            WaitToken {
                id,
                addr,
                state,
                deadline_ns,
            }
        };

        loop {
            if let Some(res) = self.poll_wait(&token, now_ns()) {
                return res;
            }
            spin_loop();
        }
    }

    /// Wasm-checked `memory.atomic.wait32` over a shared linear memory backed by `&[AtomicU32]`.
    ///
    /// Validates 4-byte alignment (`addr & 3 == 0`) and memory bounds (`addr + 4 <= len * 4`).
    pub fn wait32_in_memory(
        &self,
        memory: &[AtomicU32],
        addr: u32,
        expected: i32,
        timeout_ns: i64,
        now_ns: impl Fn() -> u64,
    ) -> Result<WaitResult, AtomicError> {
        if (addr & 3) != 0 {
            return Err(AtomicError::Unaligned);
        }
        let idx = (addr as usize) >> 2;
        let word = memory.get(idx).ok_or(AtomicError::OutOfBounds)?;

        let token = {
            let mut queues = self.queues.lock();
            let current = word.load(Ordering::SeqCst) as i32;
            if current != expected {
                return Ok(WaitResult::NotEqual);
            }
            if timeout_ns == 0 {
                return Ok(WaitResult::TimedOut);
            }
            let id = self.next_id.fetch_add(1, Ordering::Relaxed);
            let state = Arc::new(AtomicU8::new(STATE_WAITING));
            let deadline_ns = if timeout_ns < 0 {
                None
            } else {
                Some(now_ns().saturating_add(timeout_ns as u64))
            };
            queues.entry(addr).or_default().push_back(WaiterEntry {
                id,
                state: Arc::clone(&state),
            });
            WaitToken {
                id,
                addr,
                state,
                deadline_ns,
            }
        };

        loop {
            if let Some(res) = self.poll_wait(&token, now_ns()) {
                return Ok(res);
            }
            spin_loop();
        }
    }

    /// `memory.atomic.notify(addr, count) -> woken`: wakes up to `count` waiters queued
    /// at `addr` in strict FIFO order and returns the number of waiters actually woken.
    pub fn notify(&self, addr: u32, count: u32) -> u32 {
        if count == 0 {
            return 0;
        }
        let mut queues = self.queues.lock();
        let Some(q) = queues.get_mut(&addr) else {
            return 0;
        };
        let mut woken = 0u32;
        while woken < count {
            let Some(entry) = q.pop_front() else {
                break;
            };
            if entry
                .state
                .compare_exchange(
                    STATE_WAITING,
                    STATE_NOTIFIED,
                    Ordering::AcqRel,
                    Ordering::Relaxed,
                )
                .is_ok()
            {
                woken += 1;
            }
        }
        if q.is_empty() {
            queues.remove(&addr);
        }
        woken
    }

    /// Wasm-checked `memory.atomic.notify` over a shared linear memory backed by `&[AtomicU32]`.
    ///
    /// Validates 4-byte alignment (`addr & 3 == 0`) and memory bounds (`addr + 4 <= len * 4`).
    pub fn notify_in_memory(
        &self,
        memory: &[AtomicU32],
        addr: u32,
        count: u32,
    ) -> Result<u32, AtomicError> {
        if (addr & 3) != 0 {
            return Err(AtomicError::Unaligned);
        }
        let idx = (addr as usize) >> 2;
        if idx >= memory.len() {
            return Err(AtomicError::OutOfBounds);
        }
        Ok(self.notify(addr, count))
    }

    /// Returns the number of waiters currently queued at `addr`.
    pub fn waiter_count(&self, addr: u32) -> usize {
        self.queues.lock().get(&addr).map_or(0, VecDeque::len)
    }

    /// Returns the total number of waiters across all addresses.
    pub fn total_waiters(&self) -> usize {
        self.queues.lock().values().map(VecDeque::len).sum()
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use alloc::vec::Vec;
    use std::sync::Arc;
    use std::thread;
    use std::time::{Duration, Instant};

    #[test]
    fn f32x4_basic_arithmetic_and_splat() {
        let a = V128::from_f32x4([1.0, -2.5, 4.0, 9.0]);
        let b = V128::f32x4_splat(2.0);
        assert_eq!(b.to_f32x4(), [2.0, 2.0, 2.0, 2.0]);
        assert_eq!(a.f32x4_add(b).to_f32x4(), [3.0, -0.5, 6.0, 11.0]);
        assert_eq!(a.f32x4_sub(b).to_f32x4(), [-1.0, -4.5, 2.0, 7.0]);
        assert_eq!(a.f32x4_mul(b).to_f32x4(), [2.0, -5.0, 8.0, 18.0]);
        assert_eq!(a.f32x4_div(b).to_f32x4(), [0.5, -1.25, 2.0, 4.5]);
        assert_eq!(a.f32x4_dot(b), 2.0 - 5.0 + 8.0 + 18.0);
    }

    #[test]
    fn f32x4_min_max_wasm_nan_and_signed_zero_semantics() {
        let neg_zero = -0.0f32;
        let pos_zero = 0.0f32;
        let nan = f32::from_bits(0x7fc0_1234); // non-canonical payload NaN

        let a = V128::from_f32x4([pos_zero, neg_zero, 1.0, nan]);
        let b = V128::from_f32x4([neg_zero, pos_zero, nan, 2.0]);

        let mn = a.f32x4_min(b).to_f32x4();
        // min(+0.0, -0.0) == -0.0, min(-0.0, +0.0) == -0.0
        assert_eq!(mn[0].to_bits(), neg_zero.to_bits());
        assert_eq!(mn[1].to_bits(), neg_zero.to_bits());
        // NaN propagates on either side as canonical quiet NaN
        assert_eq!(mn[2].to_bits(), CANONICAL_F32_NAN_BITS);
        assert_eq!(mn[3].to_bits(), CANONICAL_F32_NAN_BITS);

        let mx = a.f32x4_max(b).to_f32x4();
        // max(+0.0, -0.0) == +0.0, max(-0.0, +0.0) == +0.0
        assert_eq!(mx[0].to_bits(), pos_zero.to_bits());
        assert_eq!(mx[1].to_bits(), pos_zero.to_bits());
        assert_eq!(mx[2].to_bits(), CANONICAL_F32_NAN_BITS);
        assert_eq!(mx[3].to_bits(), CANONICAL_F32_NAN_BITS);

        // Both -0.0 stays -0.0 for max as well.
        let both_neg = V128::f32x4_splat(-0.0).f32x4_max(V128::f32x4_splat(-0.0)).to_f32x4();
        assert_eq!(both_neg[0].to_bits(), (-0.0f32).to_bits());
    }

    #[test]
    fn f32x4_sqrt_exact_ieee754_including_subnormals_and_edge_cases() {
        // Special cases
        let special = V128::from_f32x4([0.0, -0.0, -1.0, f32::INFINITY]).f32x4_sqrt().to_f32x4();
        assert_eq!(special[0].to_bits(), 0.0f32.to_bits());
        assert_eq!(special[1].to_bits(), (-0.0f32).to_bits());
        assert_eq!(special[2].to_bits(), CANONICAL_F32_NAN_BITS);
        assert_eq!(special[3], f32::INFINITY);

        assert_eq!(f32_sqrt(f32::NEG_INFINITY).to_bits(), CANONICAL_F32_NAN_BITS);
        assert_eq!(f32_sqrt(f32::NAN).to_bits(), CANONICAL_F32_NAN_BITS);

        // Compare bit-for-bit against std hardware f32::sqrt across normals, subnormals, and extremes.
        let test_vals: [f32; 16] = [
            f32::from_bits(1),           // smallest subnormal 2^-149
            f32::from_bits(2),           // 2^-148
            f32::from_bits(0x0040_0000), // 2^-127 (largest power-of-2 subnormal)
            f32::from_bits(0x007f_ffff), // largest subnormal
            f32::MIN_POSITIVE,           // smallest normal 2^-126
            0.25,
            0.5,
            1.0,
            2.0,
            3.0,
            9.0,
            16.0,
            1e-20,
            1e20,
            f32::from_bits(0x7f7f_fffe),
            f32::MAX,
        ];
        for &v in &test_vals {
            assert_eq!(
                f32_sqrt(v).to_bits(),
                v.sqrt().to_bits(),
                "sqrt mismatch for {v:e} (bits {:#010x})",
                v.to_bits()
            );
        }

        // Sweep 4096 deterministic bit patterns across the positive finite f32 range.
        let mut x = 0x1234_5678u32;
        for _ in 0..4096 {
            x = x.wrapping_mul(1664525).wrapping_add(1013904223);
            let bits = x & 0x7f7f_ffff;
            let f = f32::from_bits(bits);
            assert_eq!(f32_sqrt(f).to_bits(), f.sqrt().to_bits());
        }
    }

    #[test]
    fn f32x4_fma_single_rounding_and_edge_cases() {
        // Classic single-rounding vs double-rounding case:
        // (1.0 + 2^-23) * (1.0 + 2^-23) - 1.0:
        // exact = 2^-22 + 2^-46; naive mul+add rounds intermediate to 1.0 + 2^-22 then subtracts 1.0 -> 2^-22,
        // whereas FMA preserves the 2^-46 term? Wait: 2^-22 + 2^-46 has 24-bit gap, so let's pick
        // exact cancellation: a = 1.0 + 2^-23, b = 1.0 - 2^-23, c = -1.0 -> exact = -2^-46!
        // Naive (a * b) rounds to 1.0, so (a * b) + c = 0.0, whereas FMA gives -2^-46!
        let a = f32::from_bits(0x3f80_0001); // 1.0 + 2^-23
        let b = f32::from_bits(0x3f7f_ffff); // 1.0 - 2^-24
        let c = -1.0f32;
        let va = V128::from_f32x4([a, 2.0, 0.0, -0.0]);
        let vb = V128::from_f32x4([b, 3.0, f32::INFINITY, 1.0]);
        let vc = V128::from_f32x4([c, 4.0, 1.0, -0.0]);
        let res = va.f32x4_fma(vb, vc).to_f32x4();

        assert_eq!(res[0].to_bits(), a.mul_add(b, c).to_bits());
        assert_ne!(res[0], (a * b) + c); // proves true single-rounding FMA!
        assert_eq!(res[1], 10.0);
        assert_eq!(res[2].to_bits(), CANONICAL_F32_NAN_BITS); // 0 * inf + 1 = NaN
        assert_eq!(res[3].to_bits(), (-0.0f32).to_bits()); // (-0.0 * 1.0) + (-0.0) = -0.0
    }

    #[test]
    fn i32x4_arithmetic_shifts_and_bitselect() {
        let a = V128::from_i32x4([i32::MAX, i32::MIN, -16, 0x0f0f_0f0f]);
        let b = V128::from_i32x4([1, -1, 3, 2]);

        assert_eq!(a.i32x4_add(b).to_i32x4(), [i32::MIN, i32::MAX, -13, 0x0f0f_0f11]);
        assert_eq!(a.i32x4_sub(b).to_i32x4(), [i32::MAX - 1, i32::MIN + 1, -19, 0x0f0f_0f0d]);
        assert_eq!(a.i32x4_mul(b).to_i32x4(), [i32::MAX, i32::MIN, -48, 0x1e1e_1e1e]);

        // Shift count masked modulo 32: shift by 34 == shift by 2
        assert_eq!(a.i32x4_shl(34).to_i32x4(), a.i32x4_shl(2).to_i32x4());
        assert_eq!(
            V128::from_i32x4([-16, 16, i32::MIN, -1]).i32x4_shr_s(34).to_i32x4(),
            [-4, 4, i32::MIN >> 2, -1]
        );
        assert_eq!(
            V128::from_i32x4([-16, 16, i32::MIN, -1]).i32x4_shr_u(2).to_u32x4(),
            [(-16i32 as u32) >> 2, 4, 0x2000_0000, 0x3fff_ffff]
        );

        // Bitselect: select bits from v1 where mask is 1, else from v2
        let v1 = V128::from_u32x4([0xAAAA_AAAA, 0xFFFF_FFFF, 0x1234_5678, 0x0000_0000]);
        let v2 = V128::from_u32x4([0x5555_5555, 0x0000_0000, 0x9ABC_DEF0, 0xFFFF_FFFF]);
        let mask = V128::from_u32x4([0xFFFF_0000, 0x0F0F_0F0F, 0x00FF_00FF, 0xFFFF_FFFF]);
        assert_eq!(
            v1.i32x4_bitselect(v2, mask).to_u32x4(),
            [0xAAAA_5555, 0x0F0F_0F0F, 0x9A34_DE78, 0x0000_0000]
        );
    }

    #[test]
    fn u8x16_swizzle_saturating_and_avgr() {
        let src = V128::from_u8x16([
            10, 20, 30, 40, 50, 60, 70, 80, 90, 100, 110, 120, 130, 140, 150, 160,
        ]);
        // Indices >= 16 must produce 0
        let idx = V128::from_u8x16([
            15, 0, 16, 255, 7, 8, 17, 128, 3, 2, 1, 0, 100, 14, 13, 12,
        ]);
        assert_eq!(
            src.u8x16_swizzle(idx).to_u8x16(),
            [160, 10, 0, 0, 80, 90, 0, 0, 40, 30, 20, 10, 0, 150, 140, 130]
        );

        let a = V128::from_u8x16([200, 255, 0, 1, 100, 250, 128, 127, 0, 1, 2, 3, 4, 5, 254, 255]);
        let b = V128::from_u8x16([100, 1, 1, 2, 200, 10, 128, 129, 0, 0, 255, 3, 5, 4, 255, 255]);

        let add = a.u8x16_add_sat(b).to_u8x16();
        assert_eq!(add[0], 255);
        assert_eq!(add[1], 255);
        assert_eq!(add[2], 1);
        assert_eq!(add[3], 3);
        assert_eq!(add[6], 255);

        let sub = a.u8x16_sub_sat(b).to_u8x16();
        assert_eq!(sub[0], 100);
        assert_eq!(sub[1], 254);
        assert_eq!(sub[2], 0);
        assert_eq!(sub[3], 0);
        assert_eq!(sub[4], 0);

        let avg = a.u8x16_avgr(b).to_u8x16();
        assert_eq!(avg[0], 150); // (200 + 100 + 1) >> 1 = 150
        assert_eq!(avg[1], 128); // (255 + 1 + 1) >> 1 = 128
        assert_eq!(avg[2], 1);   // (0 + 1 + 1) >> 1 = 1 (rounds up)
        assert_eq!(avg[14], 255); // (254 + 255 + 1) >> 1 = 255
        assert_eq!(avg[15], 255); // (255 + 255 + 1) >> 1 = 255 (no u8 overflow)
    }

    #[test]
    fn i16x8_extmul_and_q15mulr_sat() {
        let a_s = V128::from_i8x16([
            -128, -1, 0, 1, 127, -64, 32, -16,
            -128, 127, -2, 3, -4, 5, -6, 7,
        ]);
        let b_s = V128::from_i8x16([
            -128, 127, 50, -128, 127, 2, -3, 4,
            127, -128, -50, 100, -100, 20, -20, 10,
        ]);
        assert_eq!(
            a_s.i16x8_extmul_low_s(b_s).to_i16x8(),
            [16384, -127, 0, -128, 16129, -128, -96, -64]
        );
        assert_eq!(
            a_s.i16x8_extmul_high_s(b_s).to_i16x8(),
            [-16256, -16256, 100, 300, 400, 100, 120, 70]
        );

        let a_u = V128::from_u8x16([
            255, 0, 1, 200, 128, 10, 20, 30,
            255, 254, 100, 50, 25, 12, 6, 3,
        ]);
        let b_u = V128::from_u8x16([
            255, 255, 255, 200, 2, 10, 20, 30,
            2, 255, 100, 50, 4, 12, 6, 3,
        ]);
        assert_eq!(
            a_u.i16x8_extmul_low_u(b_u).to_u16x8(),
            [65025, 0, 255, 40000, 256, 100, 400, 900]
        );
        assert_eq!(
            a_u.i16x8_extmul_high_u(b_u).to_u16x8(),
            [510, 64770, 10000, 2500, 100, 144, 36, 9]
        );

        // q15mulr_sat: (-32768 * -32768) saturates to i16::MAX (32767)
        let q_a = V128::from_i16x8([i16::MIN, i16::MIN, i16::MAX, 16384, -16384, 0, 1, -1]);
        let q_b = V128::from_i16x8([i16::MIN, i16::MAX, i16::MAX, 16384, 16384, 12345, 16384, 16384]);
        assert_eq!(
            q_a.i16x8_q15mulr_sat(q_b).to_i16x8(),
            [
                i16::MAX, // (-32768 * -32768 + 0x4000) >> 15 = 32768 -> saturated to 32767
                -32767,   // (-32768 * 32767 + 0x4000) >> 15 = -32767
                32766,    // (32767 * 32767 + 0x4000) >> 15 = 32766
                8192,     // (0.5 * 0.5) in Q15 = 0.25 = 8192
                -8192,    // (-0.5 * 0.5) in Q15 = -0.25 = -8192
                0,
                1,        // (1 * 16384 + 16384) >> 15 = 1 (rounds up)
                0,        // (-1 * 16384 + 16384) >> 15 = 0
            ]
        );
    }

    #[test]
    fn atomic_wait_not_equal_and_zero_timeout() {
        let table = AtomicWaitTable::new();
        let word = AtomicI32::new(42);

        // Mismatch returns NotEqual immediately and leaves no waiters.
        let r = table.wait32(&word, 0x100, 99, -1, || 0);
        assert_eq!(r, WaitResult::NotEqual);
        assert_eq!(r.as_i32(), 1);
        assert_eq!(table.total_waiters(), 0);

        // Matching value with timeout_ns == 0 returns TimedOut immediately.
        let r = table.wait32(&word, 0x100, 42, 0, || 1000);
        assert_eq!(r, WaitResult::TimedOut);
        assert_eq!(r.as_i32(), 2);
        assert_eq!(table.total_waiters(), 0);
    }

    #[test]
    fn atomic_wait_fifo_ordering_and_partial_notify() {
        let table = AtomicWaitTable::new();

        // Register 4 waiters at addr 0x40 and 1 waiter at addr 0x44.
        let mut tokens = Vec::new();
        for _ in 0..4 {
            match table.begin_wait32(0x40, 7, 7, -1, 0) {
                WaitBegin::Waiting(t) => tokens.push(t),
                other => panic!("expected Waiting, got {other:?}"),
            }
        }
        let other_addr_token = match table.begin_wait32(0x44, 7, 7, -1, 0) {
            WaitBegin::Waiting(t) => t,
            other => panic!("expected Waiting, got {other:?}"),
        };
        assert_eq!(table.waiter_count(0x40), 4);
        assert_eq!(table.waiter_count(0x44), 1);

        // notify(_, 0) wakes nobody.
        assert_eq!(table.notify(0x40, 0), 0);
        assert_eq!(table.waiter_count(0x40), 4);

        // Wake 2 waiters: strictly tokens[0] and tokens[1] (FIFO).
        assert_eq!(table.notify(0x40, 2), 2);
        assert_eq!(table.poll_wait(&tokens[0], 0), Some(WaitResult::Ok));
        assert_eq!(table.poll_wait(&tokens[1], 0), Some(WaitResult::Ok));
        assert_eq!(table.poll_wait(&tokens[2], 0), None);
        assert_eq!(table.poll_wait(&tokens[3], 0), None);
        assert_eq!(table.poll_wait(&other_addr_token, 0), None);
        assert_eq!(table.waiter_count(0x40), 2);

        // Wake more than remaining (count = 10): only wakes 2 remaining at 0x40.
        assert_eq!(table.notify(0x40, 10), 2);
        assert_eq!(table.poll_wait(&tokens[2], 0), Some(WaitResult::Ok));
        assert_eq!(table.poll_wait(&tokens[3], 0), Some(WaitResult::Ok));
        assert_eq!(table.waiter_count(0x40), 0);
        assert_eq!(table.waiter_count(0x44), 1);

        // Clean up other address.
        assert_eq!(table.notify(0x44, 1), 1);
        assert_eq!(table.poll_wait(&other_addr_token, 0), Some(WaitResult::Ok));
        assert_eq!(table.total_waiters(), 0);
    }

    #[test]
    fn atomic_wait_deterministic_timeout_and_stale_skip() {
        let table = AtomicWaitTable::new();
        let t1 = match table.begin_wait32(0x80, 0, 0, 500, 1_000) {
            WaitBegin::Waiting(t) => t,
            other => panic!("expected Waiting, got {other:?}"),
        };
        let t2 = match table.begin_wait32(0x80, 0, 0, 2_000, 1_000) {
            WaitBegin::Waiting(t) => t,
            other => panic!("expected Waiting, got {other:?}"),
        };

        // Before deadline: both still waiting.
        assert_eq!(table.poll_wait(&t1, 1_499), None);
        assert_eq!(table.poll_wait(&t2, 1_499), None);

        // At deadline 1_500: t1 times out and is removed; t2 stays queued.
        assert_eq!(table.poll_wait(&t1, 1_500), Some(WaitResult::TimedOut));
        assert_eq!(table.waiter_count(0x80), 1);

        // Notifying 1 wakes t2.
        assert_eq!(table.notify(0x80, 1), 1);
        assert_eq!(table.poll_wait(&t2, 1_500), Some(WaitResult::Ok));
        assert_eq!(table.total_waiters(), 0);
    }

    #[test]
    fn atomic_wait_in_memory_alignment_and_bounds() {
        let table = AtomicWaitTable::new();
        let mem: Vec<AtomicU32> = (0..4).map(|i| AtomicU32::new(i)).collect(); // 16 bytes

        assert_eq!(
            table.wait32_in_memory(&mem, 2, 0, 0, || 0),
            Err(AtomicError::Unaligned)
        );
        assert_eq!(
            table.wait32_in_memory(&mem, 16, 0, 0, || 0),
            Err(AtomicError::OutOfBounds)
        );
        assert_eq!(
            table.notify_in_memory(&mem, 1, 1),
            Err(AtomicError::Unaligned)
        );
        assert_eq!(
            table.notify_in_memory(&mem, 16, 1),
            Err(AtomicError::OutOfBounds)
        );

        // Valid aligned in-bounds calls.
        assert_eq!(
            table.wait32_in_memory(&mem, 8, 99, -1, || 0),
            Ok(WaitResult::NotEqual)
        );
        assert_eq!(
            table.wait32_in_memory(&mem, 8, 2, 0, || 0),
            Ok(WaitResult::TimedOut)
        );
        assert_eq!(table.notify_in_memory(&mem, 8, 1), Ok(0));
    }

    #[test]
    fn atomic_wait_multithreaded_notify_and_timeout() {
        let table = Arc::new(AtomicWaitTable::new());
        let word = Arc::new(AtomicI32::new(1));
        let start = Instant::now();

        let t_table = Arc::clone(&table);
        let t_word = Arc::clone(&word);
        let handle = thread::spawn(move || {
            t_table.wait32(&t_word, 0x200, 1, 2_000_000_000, || {
                start.elapsed().as_nanos() as u64
            })
        });

        // Wait until the worker thread is visibly parked in the wait queue.
        while table.waiter_count(0x200) == 0 {
            thread::yield_now();
        }
        word.store(2, Ordering::SeqCst);
        let woken = table.notify(0x200, 1);
        assert_eq!(woken, 1);
        assert_eq!(handle.join().unwrap(), WaitResult::Ok);
        assert_eq!(table.total_waiters(), 0);

        // Also verify real wall-clock timeout.
        let t0 = Instant::now();
        let res = table.wait32(&word, 0x200, 2, 5_000_000, || {
            t0.elapsed().as_nanos() as u64
        });
        assert_eq!(res, WaitResult::TimedOut);
        assert!(t0.elapsed() >= Duration::from_millis(5));
        assert_eq!(table.total_waiters(), 0);
    }
}
