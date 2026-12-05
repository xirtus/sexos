// SPDX-License-Identifier: GPL-3.0-only
//! Zero-copy `TypedArray` slicing and bulk fast-math kernels for WebGL, Three.js,
//! and WebAudio (`Float32Array`, `Uint16Array`, `Uint32Array`, `Uint8ClampedArray`).
//!
//! Designed for `#![no_std]` with zero heap allocations:
//! - [`TypedSlice`] and [`TypedSliceMut`] provide bounds-checked, zero-copy subarray
//!   views (including JS-compatible negative-index `subarray_clamped`) and aligned
//!   raw-byte reinterpretation without copying.
//! - Bulk math routines ([`mat4_mul_f32`], [`mat4_transform_vec3_batch`],
//!   [`vec3_normalize_batch`], [`f32_lerp_batch`], [`pack_interleaved_vbo`]) operate
//!   directly on `&[f32]` / `&mut [f32]` slices with exact IEEE-754 arithmetic.

use core::marker::PhantomData;

/// Error returned by bounds-checked typed-array and bulk-math operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TypedArrayError {
    /// Input or output slice length does not match the required element count or stride.
    LengthMismatch,
    /// Slice length is not a multiple of the required tuple width (e.g. 3 for XYZ).
    MisalignedLength,
    /// Raw byte slice is not properly aligned or not a multiple of `size_of::<T>()`.
    UnalignedBytes,
    /// Range or offset falls outside the target typed array.
    OutOfBounds,
}

/// Discriminant for supported WebGL / WebAudio typed array element kinds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TypedArrayKind {
    Float32,
    Uint16,
    Uint32,
    Uint8Clamped,
}

mod sealed {
    /// Private supertrait: only the primitive element types below implement it, so
    /// code outside this module cannot add a `TypedElement` whose bit patterns,
    /// size or alignment would make `from_bytes` unsound.
    pub trait Sealed {}
    impl Sealed for f32 {}
    impl Sealed for u16 {}
    impl Sealed for u32 {}
    impl Sealed for u8 {}
}

/// Sealed trait for supported typed-array scalar elements (`f32`, `u16`, `u32`, `u8`).
pub trait TypedElement: sealed::Sealed + Copy + 'static {
    const KIND: TypedArrayKind;
    const BYTE_SIZE: usize = core::mem::size_of::<Self>();
    const ALIGN: usize = core::mem::align_of::<Self>();
}

impl TypedElement for f32 {
    const KIND: TypedArrayKind = TypedArrayKind::Float32;
}
impl TypedElement for u16 {
    const KIND: TypedArrayKind = TypedArrayKind::Uint16;
}
impl TypedElement for u32 {
    const KIND: TypedArrayKind = TypedArrayKind::Uint32;
}
impl TypedElement for u8 {
    const KIND: TypedArrayKind = TypedArrayKind::Uint8Clamped;
}

/// Zero-copy, bounds-checked immutable view over a typed array (`Float32Array`,
/// `Uint16Array`, `Uint32Array`, or `Uint8ClampedArray`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TypedSlice<'a, T: TypedElement> {
    data: &'a [T],
    _marker: PhantomData<T>,
}

impl<'a, T: TypedElement> TypedSlice<'a, T> {
    /// Wraps an existing typed slice with zero copying.
    #[inline]
    pub const fn new(data: &'a [T]) -> Self {
        Self {
            data,
            _marker: PhantomData,
        }
    }

    /// Reinterprets an aligned, length-valid byte slice as a zero-copy `TypedSlice`.
    #[inline]
    pub fn from_bytes(bytes: &'a [u8]) -> Result<Self, TypedArrayError> {
        if bytes.len() % T::BYTE_SIZE != 0 {
            return Err(TypedArrayError::UnalignedBytes);
        }
        if (bytes.as_ptr() as usize) % T::ALIGN != 0 {
            return Err(TypedArrayError::UnalignedBytes);
        }
        let len = bytes.len() / T::BYTE_SIZE;
        // SAFETY: alignment, element size divisibility, and lifetime `'a` are verified above;
        // `TypedElement` is only implemented for plain-old-data primitives (`f32`, `u16`, `u32`, `u8`).
        let data = unsafe { core::slice::from_raw_parts(bytes.as_ptr() as *const T, len) };
        Ok(Self::new(data))
    }

    /// Number of elements in the view.
    #[inline]
    pub const fn len(&self) -> usize {
        self.data.len()
    }

    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    /// Total size of this view in bytes.
    #[inline]
    pub const fn byte_len(&self) -> usize {
        self.data.len() * T::BYTE_SIZE
    }

    /// Underlying slice.
    #[inline]
    pub const fn as_slice(&self) -> &'a [T] {
        self.data
    }

    /// Bounds-checked element read.
    #[inline]
    pub fn get(&self, index: usize) -> Option<T> {
        self.data.get(index).copied()
    }

    /// Strictly bounds-checked zero-copy subarray `[begin..end)`.
    #[inline]
    pub fn subarray(&self, begin: usize, end: usize) -> Result<Self, TypedArrayError> {
        if begin > end || end > self.data.len() {
            return Err(TypedArrayError::OutOfBounds);
        }
        Ok(Self::new(&self.data[begin..end]))
    }

    /// ECMA-262 `TypedArray.prototype.subarray(begin, end)` zero-copy slice:
    /// negative indices count from the end, and out-of-range indices clamp to `0..=len`.
    #[inline]
    pub fn subarray_clamped(&self, begin: isize, end: Option<isize>) -> Self {
        let (s, e) = clamp_subarray_bounds(self.data.len(), begin, end);
        Self::new(&self.data[s..e])
    }
}

/// Zero-copy, bounds-checked mutable view over a typed array.
#[derive(Debug, PartialEq)]
pub struct TypedSliceMut<'a, T: TypedElement> {
    data: &'a mut [T],
    _marker: PhantomData<T>,
}

impl<'a, T: TypedElement> TypedSliceMut<'a, T> {
    /// Wraps an existing mutable slice with zero copying.
    #[inline]
    pub fn new(data: &'a mut [T]) -> Self {
        Self {
            data,
            _marker: PhantomData,
        }
    }

    /// Reinterprets an aligned, length-valid mutable byte slice as a zero-copy `TypedSliceMut`.
    #[inline]
    pub fn from_bytes_mut(bytes: &'a mut [u8]) -> Result<Self, TypedArrayError> {
        if bytes.len() % T::BYTE_SIZE != 0 {
            return Err(TypedArrayError::UnalignedBytes);
        }
        if (bytes.as_mut_ptr() as usize) % T::ALIGN != 0 {
            return Err(TypedArrayError::UnalignedBytes);
        }
        let len = bytes.len() / T::BYTE_SIZE;
        // SAFETY: alignment, divisibility, uniqueness of `&mut [u8]`, and POD element types verified.
        let data = unsafe { core::slice::from_raw_parts_mut(bytes.as_mut_ptr() as *mut T, len) };
        Ok(Self::new(data))
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.data.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    #[inline]
    pub fn byte_len(&self) -> usize {
        self.data.len() * T::BYTE_SIZE
    }

    #[inline]
    pub fn as_slice(&self) -> &[T] {
        self.data
    }

    #[inline]
    pub fn as_mut_slice(&mut self) -> &mut [T] {
        self.data
    }

    #[inline]
    pub fn as_readonly(&self) -> TypedSlice<'_, T> {
        TypedSlice::new(self.data)
    }

    /// Strictly bounds-checked zero-copy mutable subarray `[begin..end)`.
    #[inline]
    pub fn subarray_mut(&mut self, begin: usize, end: usize) -> Result<TypedSliceMut<'_, T>, TypedArrayError> {
        if begin > end || end > self.data.len() {
            return Err(TypedArrayError::OutOfBounds);
        }
        Ok(TypedSliceMut::new(&mut self.data[begin..end]))
    }

    /// ECMA-262 `TypedArray.prototype.subarray` mutable zero-copy slice.
    #[inline]
    pub fn subarray_clamped_mut(&mut self, begin: isize, end: Option<isize>) -> TypedSliceMut<'_, T> {
        let (s, e) = clamp_subarray_bounds(self.data.len(), begin, end);
        TypedSliceMut::new(&mut self.data[s..e])
    }

    /// Bulk copy `src` into `self` starting at `offset` (like `TypedArray.prototype.set`).
    #[inline]
    pub fn set(&mut self, offset: usize, src: &[T]) -> Result<(), TypedArrayError> {
        let end = offset.checked_add(src.len()).ok_or(TypedArrayError::OutOfBounds)?;
        if end > self.data.len() {
            return Err(TypedArrayError::OutOfBounds);
        }
        self.data[offset..end].copy_from_slice(src);
        Ok(())
    }

    /// Fills the entire view with `value`.
    #[inline]
    pub fn fill(&mut self, value: T) {
        self.data.fill(value);
    }
}

#[inline]
fn clamp_subarray_bounds(len: usize, begin: isize, end: Option<isize>) -> (usize, usize) {
    let clamp_idx = |idx: isize| -> usize {
        if idx < 0 {
            let abs = idx.unsigned_abs();
            len.saturating_sub(abs)
        } else {
            (idx as usize).min(len)
        }
    };
    let s = clamp_idx(begin);
    let e = match end {
        Some(raw) => clamp_idx(raw),
        None => len,
    };
    if e < s { (s, s) } else { (s, e) }
}

/// Exact IEEE-754 `f32` square root for `#![no_std]` (no `libm` dependency required).
///
/// Uses exponent-halved initial approximation followed by 4 Newton-Raphson iterations
/// in `f64`, which achieves >50 bits of precision so the final round-to-nearest-even
/// cast to `f32` is bit-exact with IEEE-754 `sqrtf`.
#[inline]
pub fn sqrt_f32(x: f32) -> f32 {
    if x == 0.0 {
        return x; // preserves +0.0 and -0.0
    }
    if x.is_nan() || x < 0.0 {
        return f32::NAN;
    }
    if x.is_infinite() {
        return f32::INFINITY;
    }
    let xd = x as f64;
    // Halve the IEEE-754 f64 exponent for an initial estimate within ~4%.
    let bits = xd.to_bits();
    let approx_bits = (bits >> 1) + 0x1ff8_0000_0000_0000;
    let mut y = f64::from_bits(approx_bits);
    // 5 Newton-Raphson iterations converge to full 53-bit f64 precision.
    y = 0.5 * (y + xd / y);
    y = 0.5 * (y + xd / y);
    y = 0.5 * (y + xd / y);
    y = 0.5 * (y + xd / y);
    y = 0.5 * (y + xd / y);
    y as f32
}

/// Column-major 4x4 matrix multiplication (`out = a * b`), matching WebGL / Three.js
/// `Matrix4.multiplyMatrices`.
#[inline]
pub fn mat4_mul_f32(a: &[f32; 16], b: &[f32; 16], out: &mut [f32; 16]) {
    let mut res = [0.0f32; 16];
    let mut col = 0;
    while col < 4 {
        let bc = col * 4;
        let b0 = b[bc];
        let b1 = b[bc + 1];
        let b2 = b[bc + 2];
        let b3 = b[bc + 3];
        res[bc] = a[0] * b0 + a[4] * b1 + a[8] * b2 + a[12] * b3;
        res[bc + 1] = a[1] * b0 + a[5] * b1 + a[9] * b2 + a[13] * b3;
        res[bc + 2] = a[2] * b0 + a[6] * b1 + a[10] * b2 + a[14] * b3;
        res[bc + 3] = a[3] * b0 + a[7] * b1 + a[11] * b2 + a[15] * b3;
        col += 1;
    }
    *out = res;
}

/// Slice-backed wrapper for [`mat4_mul_f32`], verifying all three slices have length 16.
#[inline]
pub fn mat4_mul_f32_slice(a: &[f32], b: &[f32], out: &mut [f32]) -> Result<(), TypedArrayError> {
    let a: &[f32; 16] = a.try_into().map_err(|_| TypedArrayError::LengthMismatch)?;
    let b: &[f32; 16] = b.try_into().map_err(|_| TypedArrayError::LengthMismatch)?;
    let out: &mut [f32; 16] = out.try_into().map_err(|_| TypedArrayError::LengthMismatch)?;
    mat4_mul_f32(a, b, out);
    Ok(())
}

/// Transforms `N` packed XYZ vertices (`[x0, y0, z0, x1, y1, z1, ...]`) **in place**
/// by column-major 4x4 matrix `m` (matching Three.js `Vector3.applyMatrix4`).
///
/// Uses a division-free fast path when `m` is affine (`m[3] == 0, m[7] == 0,
/// m[11] == 0, m[15] == 1`) and full perspective division otherwise.
/// Returns the number of transformed vertices (`xyz.len() / 3`).
pub fn mat4_transform_vec3_batch(m: &[f32; 16], xyz: &mut [f32]) -> Result<usize, TypedArrayError> {
    if xyz.len() % 3 != 0 {
        return Err(TypedArrayError::MisalignedLength);
    }
    let m0 = m[0];
    let m1 = m[1];
    let m2 = m[2];
    let m3 = m[3];
    let m4 = m[4];
    let m5 = m[5];
    let m6 = m[6];
    let m7 = m[7];
    let m8 = m[8];
    let m9 = m[9];
    let m10 = m[10];
    let m11 = m[11];
    let m12 = m[12];
    let m13 = m[13];
    let m14 = m[14];
    let m15 = m[15];

    let is_affine = m3 == 0.0 && m7 == 0.0 && m11 == 0.0 && m15 == 1.0;
    let count = xyz.len() / 3;

    if is_affine {
        for v in xyz.chunks_exact_mut(3) {
            let x = v[0];
            let y = v[1];
            let z = v[2];
            v[0] = m0 * x + m4 * y + m8 * z + m12;
            v[1] = m1 * x + m5 * y + m9 * z + m13;
            v[2] = m2 * x + m6 * y + m10 * z + m14;
        }
    } else {
        for v in xyz.chunks_exact_mut(3) {
            let x = v[0];
            let y = v[1];
            let z = v[2];
            let inv_w = 1.0 / (m3 * x + m7 * y + m11 * z + m15);
            v[0] = (m0 * x + m4 * y + m8 * z + m12) * inv_w;
            v[1] = (m1 * x + m5 * y + m9 * z + m13) * inv_w;
            v[2] = (m2 * x + m6 * y + m10 * z + m14) * inv_w;
        }
    }
    Ok(count)
}

/// Normalizes `N` packed XYZ vectors **in place**.
///
/// Zero-length vectors (`x*x + y*y + z*z == 0.0`) are preserved as `(0.0, 0.0, 0.0)`.
/// Returns the number of vectors processed (`xyz.len() / 3`).
pub fn vec3_normalize_batch(xyz: &mut [f32]) -> Result<usize, TypedArrayError> {
    if xyz.len() % 3 != 0 {
        return Err(TypedArrayError::MisalignedLength);
    }
    for v in xyz.chunks_exact_mut(3) {
        let x = v[0];
        let y = v[1];
        let z = v[2];
        let len_sq = x * x + y * y + z * z;
        if len_sq > 0.0 {
            let inv_len = 1.0 / sqrt_f32(len_sq);
            v[0] = x * inv_len;
            v[1] = y * inv_len;
            v[2] = z * inv_len;
        }
    }
    Ok(xyz.len() / 3)
}

/// Element-wise linear interpolation: `out[i] = a[i] + (b[i] - a[i]) * t`.
///
/// Used for WebAudio gain/parameter ramps and Three.js morph-target / keyframe blending.
/// Returns the number of elements written.
pub fn f32_lerp_batch(
    a: &[f32],
    b: &[f32],
    t: f32,
    out: &mut [f32],
) -> Result<usize, TypedArrayError> {
    let n = a.len();
    if b.len() != n || out.len() != n {
        return Err(TypedArrayError::LengthMismatch);
    }
    for i in 0..n {
        out[i] = a[i] + (b[i] - a[i]) * t;
    }
    Ok(n)
}

/// Packs separate vertex attribute arrays (`positions` [3], optional `normals` [3],
/// optional `uvs` [2]) into a single interleaved VBO `Float32Array` buffer.
///
/// Returns the total number of `f32` elements written (`vertex_count * stride`).
pub fn pack_interleaved_vbo(
    positions: &[f32],
    normals: Option<&[f32]>,
    uvs: Option<&[f32]>,
    out: &mut [f32],
) -> Result<usize, TypedArrayError> {
    if positions.len() % 3 != 0 {
        return Err(TypedArrayError::MisalignedLength);
    }
    let n_verts = positions.len() / 3;

    if let Some(norm) = normals {
        if norm.len() != n_verts * 3 {
            return Err(TypedArrayError::LengthMismatch);
        }
    }
    if let Some(uv) = uvs {
        if uv.len() != n_verts * 2 {
            return Err(TypedArrayError::LengthMismatch);
        }
    }

    let stride = 3 + if normals.is_some() { 3 } else { 0 } + if uvs.is_some() { 2 } else { 0 };
    let needed = n_verts
        .checked_mul(stride)
        .ok_or(TypedArrayError::OutOfBounds)?;
    if out.len() < needed {
        return Err(TypedArrayError::OutOfBounds);
    }

    let mut dst = 0;
    for i in 0..n_verts {
        let p = i * 3;
        out[dst] = positions[p];
        out[dst + 1] = positions[p + 1];
        out[dst + 2] = positions[p + 2];
        dst += 3;

        if let Some(norm) = normals {
            out[dst] = norm[p];
            out[dst + 1] = norm[p + 1];
            out[dst + 2] = norm[p + 2];
            dst += 3;
        }
        if let Some(uv) = uvs {
            let u = i * 2;
            out[dst] = uv[u];
            out[dst + 1] = uv[u + 1];
            dst += 2;
        }
    }

    Ok(needed)
}

/// Widens a `Uint16Array` index buffer into a `Uint32Array` while adding `base_vertex`
/// (used when merging Three.js geometries into a single draw call).
pub fn u16_to_u32_indices(
    src: &[u16],
    base_vertex: u32,
    out: &mut [u32],
) -> Result<usize, TypedArrayError> {
    if out.len() < src.len() {
        return Err(TypedArrayError::OutOfBounds);
    }
    for (o, &idx) in out.iter_mut().zip(src.iter()) {
        *o = (idx as u32).wrapping_add(base_vertex);
    }
    Ok(src.len())
}

/// Converts scaled `f32` values into a `Uint8ClampedArray` using ECMA-262 `ToUint8Clamp`
/// semantics (NaN -> 0, <=0 -> 0, >=255 -> 255, round-half-to-even).
pub fn f32_to_u8_clamped(
    src: &[f32],
    scale: f32,
    out: &mut [u8],
) -> Result<usize, TypedArrayError> {
    if out.len() < src.len() {
        return Err(TypedArrayError::OutOfBounds);
    }
    for (o, &v) in out.iter_mut().zip(src.iter()) {
        *o = to_uint8_clamp(v * scale);
    }
    Ok(src.len())
}

/// ECMA-262 `ToUint8Clamp` (round-half-to-even, clamped to `0..=255`, `NaN -> 0`).
#[inline]
pub fn to_uint8_clamp(v: f32) -> u8 {
    if v.is_nan() || v <= 0.0 {
        return 0;
    }
    if v >= 255.0 {
        return 255;
    }
    let f = v as u8;
    let frac = v - (f as f32);
    if frac > 0.5 {
        f + 1
    } else if frac < 0.5 {
        f
    } else if f & 1 == 1 {
        f + 1
    } else {
        f
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sqrt_f32_ieee754_exact() {
        // Edge cases
        assert_eq!(sqrt_f32(0.0).to_bits(), 0.0f32.to_bits());
        assert_eq!(sqrt_f32(-0.0).to_bits(), (-0.0f32).to_bits());
        assert!(sqrt_f32(-1.0).is_nan());
        assert!(sqrt_f32(f32::NAN).is_nan());
        assert_eq!(sqrt_f32(f32::INFINITY), f32::INFINITY);

        // Exact comparison against std f32::sqrt across wide dynamic range (incl. subnormals)
        let samples = [
            f32::from_bits(1),
            f32::MIN_POSITIVE,
            1e-20,
            0.25,
            0.5,
            1.0,
            2.0,
            3.0,
            9.0,
            14.0,
            123.456,
            65536.0,
            1e12,
            1e30,
            f32::MAX,
        ];
        for x in samples {
            let got = sqrt_f32(x);
            let want = x.sqrt();
            assert_eq!(
                got.to_bits(),
                want.to_bits(),
                "sqrt_f32({x}) = {got} ({:#x}) != {want} ({:#x})",
                got.to_bits(),
                want.to_bits()
            );
        }
    }

    #[test]
    fn mat4_mul_f32_identity_and_trs() {
        let id: [f32; 16] = [
            1.0, 0.0, 0.0, 0.0,
            0.0, 1.0, 0.0, 0.0,
            0.0, 0.0, 1.0, 0.0,
            0.0, 0.0, 0.0, 1.0,
        ];
        // Column-major translation by (10, 20, 30)
        let trans: [f32; 16] = [
            1.0, 0.0, 0.0, 0.0,
            0.0, 1.0, 0.0, 0.0,
            0.0, 0.0, 1.0, 0.0,
            10.0, 20.0, 30.0, 1.0,
        ];
        // Column-major scale by (2, 3, 4)
        let scale: [f32; 16] = [
            2.0, 0.0, 0.0, 0.0,
            0.0, 3.0, 0.0, 0.0,
            0.0, 0.0, 4.0, 0.0,
            0.0, 0.0, 0.0, 1.0,
        ];

        let mut out = [0.0f32; 16];
        mat4_mul_f32(&id, &trans, &mut out);
        assert_eq!(out, trans);

        // T * S: scales first, then translates
        mat4_mul_f32(&trans, &scale, &mut out);
        assert_eq!(
            out,
            [
                2.0, 0.0, 0.0, 0.0,
                0.0, 3.0, 0.0, 0.0,
                0.0, 0.0, 4.0, 0.0,
                10.0, 20.0, 30.0, 1.0,
            ]
        );

        // Slice-checked error case
        let mut short = [0.0f32; 15];
        assert_eq!(
            mat4_mul_f32_slice(&trans, &scale, &mut short),
            Err(TypedArrayError::LengthMismatch)
        );
    }

    #[test]
    fn mat4_transform_vec3_batch_affine_and_projective() {
        // Scale (2, 3, 4) + Translate (10, 20, 30)
        let affine: [f32; 16] = [
            2.0, 0.0, 0.0, 0.0,
            0.0, 3.0, 0.0, 0.0,
            0.0, 0.0, 4.0, 0.0,
            10.0, 20.0, 30.0, 1.0,
        ];
        let mut verts = [1.0f32, 2.0, 3.0, -1.0, 0.0, 5.0];
        let n = mat4_transform_vec3_batch(&affine, &mut verts).unwrap();
        assert_eq!(n, 2);
        assert_eq!(verts, [12.0, 26.0, 42.0, 8.0, 20.0, 50.0]);

        // Projective matrix with w = 2.0
        let proj: [f32; 16] = [
            2.0, 0.0, 0.0, 0.0,
            0.0, 2.0, 0.0, 0.0,
            0.0, 0.0, 2.0, 0.0,
            4.0, 6.0, 8.0, 2.0,
        ];
        let mut pverts = [1.0f32, 2.0, 3.0];
        assert_eq!(mat4_transform_vec3_batch(&proj, &mut pverts), Ok(1));
        assert_eq!(pverts, [3.0, 5.0, 7.0]);

        // Misaligned length rejected
        let mut bad = [1.0f32, 2.0, 3.0, 4.0];
        assert_eq!(
            mat4_transform_vec3_batch(&affine, &mut bad),
            Err(TypedArrayError::MisalignedLength)
        );
    }

    #[test]
    fn vec3_normalize_batch_exact_and_zero_safe() {
        let mut v = [3.0f32, 4.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, -5.0];
        let n = vec3_normalize_batch(&mut v).unwrap();
        assert_eq!(n, 3);
        assert!((v[0] - 0.6).abs() <= 1e-6);
        assert!((v[1] - 0.8).abs() <= 1e-6);
        assert_eq!(v[2], 0.0);
        // Zero vector remains zero (no NaN)
        assert_eq!(&v[3..6], &[0.0, 0.0, 0.0]);
        assert_eq!(&v[6..9], &[0.0, 0.0, -1.0]);

        let mut bad = [1.0f32, 2.0];
        assert_eq!(vec3_normalize_batch(&mut bad), Err(TypedArrayError::MisalignedLength));
    }

    #[test]
    fn f32_lerp_batch_exact() {
        let a = [0.0f32, 10.0, -4.0, 1.0];
        let b = [10.0f32, 20.0, 4.0, 5.0];
        let mut out = [0.0f32; 4];

        assert_eq!(f32_lerp_batch(&a, &b, 0.25, &mut out), Ok(4));
        assert_eq!(out, [2.5, 12.5, -2.0, 2.0]);

        assert_eq!(f32_lerp_batch(&a, &b, 0.0, &mut out), Ok(4));
        assert_eq!(out, a);

        assert_eq!(f32_lerp_batch(&a, &b, 1.0, &mut out), Ok(4));
        assert_eq!(out, b);

        let mut short = [0.0f32; 3];
        assert_eq!(
            f32_lerp_batch(&a, &b, 0.5, &mut short),
            Err(TypedArrayError::LengthMismatch)
        );
    }

    #[test]
    fn pack_interleaved_vbo_layout_and_bounds() {
        let pos = [1.0f32, 2.0, 3.0, 4.0, 5.0, 6.0];
        let norm = [0.0f32, 1.0, 0.0, 0.0, 0.0, 1.0];
        let uv = [0.25f32, 0.75, 1.0, 0.0];
        let mut out = [0.0f32; 16];

        let written = pack_interleaved_vbo(&pos, Some(&norm), Some(&uv), &mut out).unwrap();
        assert_eq!(written, 16);
        assert_eq!(
            out,
            [
                1.0, 2.0, 3.0, 0.0, 1.0, 0.0, 0.25, 0.75,
                4.0, 5.0, 6.0, 0.0, 0.0, 1.0, 1.0, 0.0,
            ]
        );

        // Positions + UVs only (stride 5)
        let mut out_pu = [0.0f32; 10];
        assert_eq!(pack_interleaved_vbo(&pos, None, Some(&uv), &mut out_pu), Ok(10));
        assert_eq!(out_pu, [1.0, 2.0, 3.0, 0.25, 0.75, 4.0, 5.0, 6.0, 1.0, 0.0]);

        // Output buffer too small
        let mut tiny = [0.0f32; 15];
        assert_eq!(
            pack_interleaved_vbo(&pos, Some(&norm), Some(&uv), &mut tiny),
            Err(TypedArrayError::OutOfBounds)
        );
    }

    #[test]
    fn typed_slice_zero_copy_subarray_and_conversions() {
        let mut backing = [10.0f32, 20.0, 30.0, 40.0, 50.0];
        let base_ptr = backing.as_ptr();

        // Zero-copy subarray shares the exact backing memory address.
        let view = TypedSlice::new(&backing);
        assert_eq!(view.len(), 5);
        assert_eq!(view.byte_len(), 20);
        let sub = view.subarray(1, 4).unwrap();
        assert_eq!(sub.as_slice(), &[20.0, 30.0, 40.0]);
        assert_eq!(sub.as_slice().as_ptr(), unsafe { base_ptr.add(1) });

        // Out-of-bounds strict subarray rejected
        assert_eq!(view.subarray(3, 6), Err(TypedArrayError::OutOfBounds));
        assert_eq!(view.subarray(4, 2), Err(TypedArrayError::OutOfBounds));

        // JS-style clamped negative indices
        assert_eq!(view.subarray_clamped(-2, None).as_slice(), &[40.0, 50.0]);
        assert_eq!(view.subarray_clamped(-100, Some(2)).as_slice(), &[10.0, 20.0]);
        assert_eq!(view.subarray_clamped(3, Some(1)).as_slice(), &[] as &[f32]);

        // Mutable subarray + bulk set
        let mut mut_view = TypedSliceMut::new(&mut backing);
        mut_view.set(1, &[200.0, 300.0]).unwrap();
        assert_eq!(mut_view.as_slice(), &[10.0, 200.0, 300.0, 40.0, 50.0]);
        assert_eq!(mut_view.set(4, &[1.0, 2.0]), Err(TypedArrayError::OutOfBounds));

        // Uint16 -> Uint32 index widening with base vertex
        let idx16 = [0u16, 1, 2, 2, 3, 0];
        let mut idx32 = [0u32; 6];
        assert_eq!(u16_to_u32_indices(&idx16, 100, &mut idx32), Ok(6));
        assert_eq!(idx32, [100, 101, 102, 102, 103, 100]);

        // Uint8ClampedArray ECMA-262 round-half-to-even + clamping
        let floats = [f32::NAN, -1.0, 0.0, 0.5, 1.5, 2.5, 3.5, 254.6, 300.0];
        let mut clamped = [0u8; 9];
        assert_eq!(f32_to_u8_clamped(&floats, 1.0, &mut clamped), Ok(9));
        assert_eq!(clamped, [0, 0, 0, 0, 2, 2, 4, 255, 255]);

        // Aligned byte reinterpretation (Uint8 -> Uint16)
        let aligned_u16 = [0x1234u16, 0x5678u16];
        let raw_bytes: &[u8] = unsafe {
            core::slice::from_raw_parts(aligned_u16.as_ptr() as *const u8, 4)
        };
        let reinterpreted = TypedSlice::<u16>::from_bytes(raw_bytes).unwrap();
        assert_eq!(reinterpreted.as_slice(), &aligned_u16);
        assert_eq!(
            TypedSlice::<u16>::from_bytes(&raw_bytes[..3]),
            Err(TypedArrayError::UnalignedBytes)
        );
    }
}
