// SPDX-License-Identifier: GPL-3.0-only
//! Pure-Rust block-quantized `Q4_0` / `Q8_0` kernels, fused dot products, cache-friendly
//! unrolled matrix-vector multiplication, and quantization SNR verification.
//!
//! Block layouts match GGML / GGUF binary representations byte-for-byte:
//! - [`BlockQ4_0`]: 18 bytes = 1 IEEE-754 `f16` scale (`d`) + 16 packed bytes (32 4-bit
//!   weights in split-half nibble order, bias `-8`).
//! - [`BlockQ8_0`]: 34 bytes = 1 IEEE-754 `f16` scale (`d`) + 32 signed `i8` weights.

#![allow(dead_code)]

use std::fmt;

/// Number of scalar weights per `Q4_0` block.
pub const QK4_0: usize = 32;
/// Number of scalar weights per `Q8_0` block.
pub const QK8_0: usize = 32;
/// Encoded byte size of one `Q4_0` block (2-byte f16 scale + 16 nibble bytes).
pub const Q4_0_BLOCK_BYTES: usize = 18;
/// Encoded byte size of one `Q8_0` block (2-byte f16 scale + 32 int8 weights).
pub const Q8_0_BLOCK_BYTES: usize = 34;

/// Errors returned by quantized kernel operations on shape or dimension mismatches.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QuantError {
    /// Input length was not a multiple of the quantization block size (`32`).
    UnalignedLength { len: usize, block_size: usize },
    /// Matrix / vector dimensions did not match the supplied buffers.
    DimensionMismatch { expected: usize, actual: usize },
    /// Arithmetic overflow while computing buffer dimensions.
    Overflow,
}

impl fmt::Display for QuantError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnalignedLength { len, block_size } => {
                write!(f, "length {len} is not a multiple of block size {block_size}")
            }
            Self::DimensionMismatch { expected, actual } => {
                write!(f, "dimension mismatch: expected {expected}, got {actual}")
            }
            Self::Overflow => write!(f, "arithmetic overflow in quantized tensor dimensions"),
        }
    }
}

impl std::error::Error for QuantError {}

/// Converts an IEEE-754 binary16 (`f16`) bit pattern to `f32`.
#[inline]
pub fn f16_to_f32(bits: u16) -> f32 {
    let sign = u32::from(bits & 0x8000) << 16;
    let exp = u32::from((bits >> 10) & 0x1F);
    let frac = u32::from(bits & 0x03FF);

    if exp == 0 {
        if frac == 0 {
            return f32::from_bits(sign);
        }
        // Normalize f16 subnormal: value = (-1)^sign * frac * 2^-24.
        let shift = (frac as u16).leading_zeros() - 5;
        let norm_frac = (frac << shift) & 0x03FF;
        let f32_exp = 113u32 - shift;
        return f32::from_bits(sign | (f32_exp << 23) | (norm_frac << 13));
    }

    if exp == 31 {
        if frac == 0 {
            return f32::from_bits(sign | 0x7F80_0000);
        }
        return f32::from_bits(sign | 0x7FC0_0000 | (frac << 13));
    }

    let f32_exp = exp + 112;
    f32::from_bits(sign | (f32_exp << 23) | (frac << 13))
}

/// Converts an `f32` value to an IEEE-754 binary16 (`f16`) bit pattern using
/// round-to-nearest-even.
#[inline]
pub fn f32_to_f16(val: f32) -> u16 {
    let bits = val.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xFF) as i32;
    let frac = bits & 0x007F_FFFF;

    if exp == 255 {
        if frac == 0 {
            return sign | 0x7C00;
        }
        return sign | 0x7E00 | ((frac >> 13) as u16);
    }

    let unbiased = exp - 127;
    if unbiased > 15 {
        return sign | 0x7C00;
    }
    if unbiased < -24 {
        return sign;
    }

    if unbiased < -14 {
        // Subnormal f16 range: -24 <= unbiased <= -15.
        let mant = frac | 0x0080_0000;
        let shift = (-1 - unbiased) as u32;
        let half = 1u32 << (shift - 1);
        let mask = (1u32 << shift) - 1;
        let mut q = mant >> shift;
        let rem = mant & mask;
        if rem > half || (rem == half && (q & 1) != 0) {
            q += 1;
        }
        return sign | (q as u16);
    }

    let mut h_exp = (unbiased + 15) as u32;
    let mut q = frac >> 13;
    let rem = frac & 0x1FFF;
    if rem > 0x1000 || (rem == 0x1000 && (q & 1) != 0) {
        q += 1;
        if q == 0x0400 {
            q = 0;
            h_exp += 1;
            if h_exp >= 31 {
                return sign | 0x7C00;
            }
        }
    }

    sign | ((h_exp as u16) << 10) | (q as u16)
}

/// GGML-compatible `Q4_0` quantization block (32 weights + 1 f16 scale = 18 bytes).
///
/// Nibble layout matches GGML split-half packing:
/// - Low nibble (`qs[j] & 0x0F`) stores weight index `j` (`0..16`).
/// - High nibble (`qs[j] >> 4`) stores weight index `j + 16` (`16..32`).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlockQ4_0 {
    /// IEEE-754 `f16` block scale factor.
    pub d: u16,
    /// 16 bytes holding 32 unsigned 4-bit nibbles (bias `-8`).
    pub qs: [u8; QK4_0 / 2],
}

impl BlockQ4_0 {
    /// Decodes a `BlockQ4_0` from an 18-byte little-endian GGUF slice.
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < Q4_0_BLOCK_BYTES {
            return None;
        }
        let d = u16::from_le_bytes([bytes[0], bytes[1]]);
        let mut qs = [0u8; QK4_0 / 2];
        qs.copy_from_slice(&bytes[2..Q4_0_BLOCK_BYTES]);
        Some(Self { d, qs })
    }

    /// Serializes this block to its 18-byte little-endian GGUF representation.
    pub fn to_bytes(self) -> [u8; Q4_0_BLOCK_BYTES] {
        let mut out = [0u8; Q4_0_BLOCK_BYTES];
        out[0..2].copy_from_slice(&self.d.to_le_bytes());
        out[2..Q4_0_BLOCK_BYTES].copy_from_slice(&self.qs);
        out
    }

    /// Decodes a contiguous GGUF `Q4_0` tensor payload into a `Vec<BlockQ4_0>`.
    pub fn vec_from_bytes(bytes: &[u8]) -> Result<Vec<Self>, QuantError> {
        if bytes.len() % Q4_0_BLOCK_BYTES != 0 {
            return Err(QuantError::UnalignedLength {
                len: bytes.len(),
                block_size: Q4_0_BLOCK_BYTES,
            });
        }
        let mut out = Vec::with_capacity(bytes.len() / Q4_0_BLOCK_BYTES);
        for chunk in bytes.chunks_exact(Q4_0_BLOCK_BYTES) {
            if let Some(blk) = Self::from_bytes(chunk) {
                out.push(blk);
            }
        }
        Ok(out)
    }
}

/// GGML-compatible `Q8_0` quantization block (32 int8 weights + 1 f16 scale = 34 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlockQ8_0 {
    /// IEEE-754 `f16` block scale factor.
    pub d: u16,
    /// 32 signed 8-bit quantized weights (`-127..=127`).
    pub qs: [i8; QK8_0],
}

impl BlockQ8_0 {
    /// Decodes a `BlockQ8_0` from a 34-byte little-endian GGUF slice.
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < Q8_0_BLOCK_BYTES {
            return None;
        }
        let d = u16::from_le_bytes([bytes[0], bytes[1]]);
        let mut qs = [0i8; QK8_0];
        for (dst, &src) in qs.iter_mut().zip(&bytes[2..Q8_0_BLOCK_BYTES]) {
            *dst = src as i8;
        }
        Some(Self { d, qs })
    }

    /// Serializes this block to its 34-byte little-endian GGUF representation.
    pub fn to_bytes(self) -> [u8; Q8_0_BLOCK_BYTES] {
        let mut out = [0u8; Q8_0_BLOCK_BYTES];
        out[0..2].copy_from_slice(&self.d.to_le_bytes());
        for (dst, &src) in out[2..Q8_0_BLOCK_BYTES].iter_mut().zip(&self.qs) {
            *dst = src as u8;
        }
        out
    }

    /// Decodes a contiguous GGUF `Q8_0` tensor payload into a `Vec<BlockQ8_0>`.
    pub fn vec_from_bytes(bytes: &[u8]) -> Result<Vec<Self>, QuantError> {
        if bytes.len() % Q8_0_BLOCK_BYTES != 0 {
            return Err(QuantError::UnalignedLength {
                len: bytes.len(),
                block_size: Q8_0_BLOCK_BYTES,
            });
        }
        let mut out = Vec::with_capacity(bytes.len() / Q8_0_BLOCK_BYTES);
        for chunk in bytes.chunks_exact(Q8_0_BLOCK_BYTES) {
            if let Some(blk) = Self::from_bytes(chunk) {
                out.push(blk);
            }
        }
        Ok(out)
    }
}

/// Quantizes 32 `f32` weights into a single [`BlockQ4_0`].
pub fn quantize_block_q4_0(src: &[f32; QK4_0]) -> BlockQ4_0 {
    let mut amax = 0.0f32;
    let mut signed_max = 0.0f32;
    for &v in src {
        let av = v.abs();
        if av > amax {
            amax = av;
            signed_max = v;
        }
    }

    let d_raw = signed_max / -8.0;
    let d_f16 = f32_to_f16(d_raw);
    let d_quant = f16_to_f32(d_f16);
    let inv_d = if d_quant != 0.0 { 1.0 / d_quant } else { 0.0 };

    let mut qs = [0u8; QK4_0 / 2];
    for j in 0..(QK4_0 / 2) {
        let v0 = src[j] * inv_d;
        let v1 = src[j + 16] * inv_d;
        let q0 = (v0 + 8.5).floor().clamp(0.0, 15.0) as u8;
        let q1 = (v1 + 8.5).floor().clamp(0.0, 15.0) as u8;
        qs[j] = (q0 & 0x0F) | ((q1 & 0x0F) << 4);
    }

    BlockQ4_0 { d: d_f16, qs }
}

/// Dequantizes a single [`BlockQ4_0`] back into 32 `f32` weights.
pub fn dequantize_block_q4_0(block: &BlockQ4_0) -> [f32; QK4_0] {
    let d = f16_to_f32(block.d);
    let mut out = [0.0f32; QK4_0];
    for j in 0..(QK4_0 / 2) {
        let packed = block.qs[j];
        let q0 = i32::from(packed & 0x0F) - 8;
        let q1 = i32::from(packed >> 4) - 8;
        out[j] = (q0 as f32) * d;
        out[j + 16] = (q1 as f32) * d;
    }
    out
}

/// Quantizes an `f32` slice (length must be a multiple of 32) into `Q4_0` blocks.
pub fn quantize_q4_0(src: &[f32]) -> Result<Vec<BlockQ4_0>, QuantError> {
    if src.len() % QK4_0 != 0 {
        return Err(QuantError::UnalignedLength {
            len: src.len(),
            block_size: QK4_0,
        });
    }
    let mut out = Vec::with_capacity(src.len() / QK4_0);
    for chunk in src.chunks_exact(QK4_0) {
        let arr: &[f32; QK4_0] = chunk.try_into().unwrap();
        out.push(quantize_block_q4_0(arr));
    }
    Ok(out)
}

/// Dequantizes a slice of `Q4_0` blocks into a contiguous `Vec<f32>`.
pub fn dequantize_q4_0(blocks: &[BlockQ4_0]) -> Vec<f32> {
    let mut out = Vec::with_capacity(blocks.len() * QK4_0);
    for blk in blocks {
        out.extend_from_slice(&dequantize_block_q4_0(blk));
    }
    out
}

/// Quantizes 32 `f32` weights into a single [`BlockQ8_0`].
pub fn quantize_block_q8_0(src: &[f32; QK8_0]) -> BlockQ8_0 {
    let mut amax = 0.0f32;
    for &v in src {
        let av = v.abs();
        if av > amax {
            amax = av;
        }
    }

    let d_raw = amax / 127.0;
    let d_f16 = f32_to_f16(d_raw);
    let d_quant = f16_to_f32(d_f16);
    let inv_d = if d_quant != 0.0 { 1.0 / d_quant } else { 0.0 };

    let mut qs = [0i8; QK8_0];
    for (dst, &v) in qs.iter_mut().zip(src.iter()) {
        *dst = (v * inv_d).round().clamp(-127.0, 127.0) as i8;
    }

    BlockQ8_0 { d: d_f16, qs }
}

/// Dequantizes a single [`BlockQ8_0`] back into 32 `f32` weights.
pub fn dequantize_block_q8_0(block: &BlockQ8_0) -> [f32; QK8_0] {
    let d = f16_to_f32(block.d);
    let mut out = [0.0f32; QK8_0];
    for (dst, &q) in out.iter_mut().zip(block.qs.iter()) {
        *dst = f32::from(q) * d;
    }
    out
}

/// Quantizes an `f32` slice (length must be a multiple of 32) into `Q8_0` blocks.
pub fn quantize_q8_0(src: &[f32]) -> Result<Vec<BlockQ8_0>, QuantError> {
    if src.len() % QK8_0 != 0 {
        return Err(QuantError::UnalignedLength {
            len: src.len(),
            block_size: QK8_0,
        });
    }
    let mut out = Vec::with_capacity(src.len() / QK8_0);
    for chunk in src.chunks_exact(QK8_0) {
        let arr: &[f32; QK8_0] = chunk.try_into().unwrap();
        out.push(quantize_block_q8_0(arr));
    }
    Ok(out)
}

/// Dequantizes a slice of `Q8_0` blocks into a contiguous `Vec<f32>`.
pub fn dequantize_q8_0(blocks: &[BlockQ8_0]) -> Vec<f32> {
    let mut out = Vec::with_capacity(blocks.len() * QK8_0);
    for blk in blocks {
        out.extend_from_slice(&dequantize_block_q8_0(blk));
    }
    out
}

/// Fused inner kernel for one `Q4_0` block against 32 `f32` activations with 4-way unrolled
/// accumulation (scale applied once per block).
#[inline]
fn dot_block_q4_0_f32(blk: &BlockQ4_0, x: &[f32]) -> f32 {
    debug_assert!(x.len() >= QK4_0);
    let d = f16_to_f32(blk.d);
    if d == 0.0 {
        return 0.0;
    }

    let mut s0 = 0.0f32;
    let mut s1 = 0.0f32;
    let mut s2 = 0.0f32;
    let mut s3 = 0.0f32;

    // Unroll 4 packed bytes (= 8 weights: 4 low-half + 4 high-half) per iteration.
    let mut j = 0usize;
    while j < 16 {
        let b0 = blk.qs[j];
        let b1 = blk.qs[j + 1];
        let b2 = blk.qs[j + 2];
        let b3 = blk.qs[j + 3];

        s0 += ((i32::from(b0 & 0x0F) - 8) as f32) * x[j]
            + ((i32::from(b0 >> 4) - 8) as f32) * x[j + 16];
        s1 += ((i32::from(b1 & 0x0F) - 8) as f32) * x[j + 1]
            + ((i32::from(b1 >> 4) - 8) as f32) * x[j + 17];
        s2 += ((i32::from(b2 & 0x0F) - 8) as f32) * x[j + 2]
            + ((i32::from(b2 >> 4) - 8) as f32) * x[j + 18];
        s3 += ((i32::from(b3 & 0x0F) - 8) as f32) * x[j + 3]
            + ((i32::from(b3 >> 4) - 8) as f32) * x[j + 19];

        j += 4;
    }

    d * ((s0 + s1) + (s2 + s3))
}

/// Fused inner kernel for one `Q8_0` block against 32 `f32` activations with 4-way unrolled
/// accumulation (scale applied once per block).
#[inline]
fn dot_block_q8_0_f32(blk: &BlockQ8_0, x: &[f32]) -> f32 {
    debug_assert!(x.len() >= QK8_0);
    let d = f16_to_f32(blk.d);
    if d == 0.0 {
        return 0.0;
    }

    let mut s0 = 0.0f32;
    let mut s1 = 0.0f32;
    let mut s2 = 0.0f32;
    let mut s3 = 0.0f32;

    let mut j = 0usize;
    while j < QK8_0 {
        s0 += f32::from(blk.qs[j]) * x[j];
        s1 += f32::from(blk.qs[j + 1]) * x[j + 1];
        s2 += f32::from(blk.qs[j + 2]) * x[j + 2];
        s3 += f32::from(blk.qs[j + 3]) * x[j + 3];
        j += 4;
    }

    d * ((s0 + s1) + (s2 + s3))
}

/// Integer-accumulated fused inner kernel for one `Q4_0` block against one `Q8_0` block.
#[inline]
fn dot_block_q4_0_q8_0(w: &BlockQ4_0, x: &BlockQ8_0) -> f32 {
    let scale = f16_to_f32(w.d) * f16_to_f32(x.d);
    if scale == 0.0 {
        return 0.0;
    }

    let mut i0 = 0i32;
    let mut i1 = 0i32;
    let mut i2 = 0i32;
    let mut i3 = 0i32;

    let mut j = 0usize;
    while j < 16 {
        let b0 = w.qs[j];
        let b1 = w.qs[j + 1];
        let b2 = w.qs[j + 2];
        let b3 = w.qs[j + 3];

        i0 += (i32::from(b0 & 0x0F) - 8) * i32::from(x.qs[j])
            + (i32::from(b0 >> 4) - 8) * i32::from(x.qs[j + 16]);
        i1 += (i32::from(b1 & 0x0F) - 8) * i32::from(x.qs[j + 1])
            + (i32::from(b1 >> 4) - 8) * i32::from(x.qs[j + 17]);
        i2 += (i32::from(b2 & 0x0F) - 8) * i32::from(x.qs[j + 2])
            + (i32::from(b2 >> 4) - 8) * i32::from(x.qs[j + 18]);
        i3 += (i32::from(b3 & 0x0F) - 8) * i32::from(x.qs[j + 3])
            + (i32::from(b3 >> 4) - 8) * i32::from(x.qs[j + 19]);

        j += 4;
    }

    scale * ((i0 + i1 + i2 + i3) as f32)
}

/// Integer-accumulated fused inner kernel for one `Q8_0` block against one `Q8_0` block.
#[inline]
fn dot_block_q8_0_q8_0(w: &BlockQ8_0, x: &BlockQ8_0) -> f32 {
    let scale = f16_to_f32(w.d) * f16_to_f32(x.d);
    if scale == 0.0 {
        return 0.0;
    }

    let mut i0 = 0i32;
    let mut i1 = 0i32;
    let mut i2 = 0i32;
    let mut i3 = 0i32;

    let mut j = 0usize;
    while j < QK8_0 {
        i0 += i32::from(w.qs[j]) * i32::from(x.qs[j]);
        i1 += i32::from(w.qs[j + 1]) * i32::from(x.qs[j + 1]);
        i2 += i32::from(w.qs[j + 2]) * i32::from(x.qs[j + 2]);
        i3 += i32::from(w.qs[j + 3]) * i32::from(x.qs[j + 3]);
        j += 4;
    }

    scale * ((i0 + i1 + i2 + i3) as f32)
}

/// Fused quantized dot product between `Q4_0` weights and an `f32` activation vector.
pub fn dot_q4_0_f32(w_blocks: &[BlockQ4_0], x: &[f32]) -> Result<f32, QuantError> {
    let expected = w_blocks
        .len()
        .checked_mul(QK4_0)
        .ok_or(QuantError::Overflow)?;
    if x.len() != expected {
        return Err(QuantError::DimensionMismatch {
            expected,
            actual: x.len(),
        });
    }
    let mut acc = 0.0f32;
    for (blk, x_chunk) in w_blocks.iter().zip(x.chunks_exact(QK4_0)) {
        acc += dot_block_q4_0_f32(blk, x_chunk);
    }
    Ok(acc)
}

/// Fused integer-accumulated dot product between `Q4_0` weights and `Q8_0` activations.
pub fn dot_q4_0_q8_0(w_blocks: &[BlockQ4_0], x_blocks: &[BlockQ8_0]) -> Result<f32, QuantError> {
    if w_blocks.len() != x_blocks.len() {
        return Err(QuantError::DimensionMismatch {
            expected: w_blocks.len(),
            actual: x_blocks.len(),
        });
    }
    let mut acc = 0.0f32;
    for (wb, xb) in w_blocks.iter().zip(x_blocks.iter()) {
        acc += dot_block_q4_0_q8_0(wb, xb);
    }
    Ok(acc)
}

/// Fused quantized dot product between `Q8_0` weights and an `f32` activation vector.
pub fn dot_q8_0_f32(w_blocks: &[BlockQ8_0], x: &[f32]) -> Result<f32, QuantError> {
    let expected = w_blocks
        .len()
        .checked_mul(QK8_0)
        .ok_or(QuantError::Overflow)?;
    if x.len() != expected {
        return Err(QuantError::DimensionMismatch {
            expected,
            actual: x.len(),
        });
    }
    let mut acc = 0.0f32;
    for (blk, x_chunk) in w_blocks.iter().zip(x.chunks_exact(QK8_0)) {
        acc += dot_block_q8_0_f32(blk, x_chunk);
    }
    Ok(acc)
}

/// Fused integer-accumulated dot product between `Q8_0` weights and `Q8_0` activations.
pub fn dot_q8_0_q8_0(w_blocks: &[BlockQ8_0], x_blocks: &[BlockQ8_0]) -> Result<f32, QuantError> {
    if w_blocks.len() != x_blocks.len() {
        return Err(QuantError::DimensionMismatch {
            expected: w_blocks.len(),
            actual: x_blocks.len(),
        });
    }
    let mut acc = 0.0f32;
    for (wb, xb) in w_blocks.iter().zip(x_blocks.iter()) {
        acc += dot_block_q8_0_q8_0(wb, xb);
    }
    Ok(acc)
}

/// Cache-friendly 4-row-tiled fused matrix-vector multiply: `out = W_q4_0 * x`.
///
/// Reuses each 32-element activation tile of `x` across 4 weight rows simultaneously to keep
/// `x` hot in L1 cache and reduce memory traffic.
pub fn matvec_q4_0(
    weights: &[BlockQ4_0],
    x: &[f32],
    rows: usize,
    cols: usize,
    out: &mut [f32],
) -> Result<(), QuantError> {
    if cols % QK4_0 != 0 {
        return Err(QuantError::UnalignedLength {
            len: cols,
            block_size: QK4_0,
        });
    }
    if x.len() != cols {
        return Err(QuantError::DimensionMismatch {
            expected: cols,
            actual: x.len(),
        });
    }
    if out.len() != rows {
        return Err(QuantError::DimensionMismatch {
            expected: rows,
            actual: out.len(),
        });
    }
    let blocks_per_row = cols / QK4_0;
    let expected_blocks = rows
        .checked_mul(blocks_per_row)
        .ok_or(QuantError::Overflow)?;
    if weights.len() != expected_blocks {
        return Err(QuantError::DimensionMismatch {
            expected: expected_blocks,
            actual: weights.len(),
        });
    }

    let mut r = 0usize;
    while r + 4 <= rows {
        let row0 = &weights[r * blocks_per_row..(r + 1) * blocks_per_row];
        let row1 = &weights[(r + 1) * blocks_per_row..(r + 2) * blocks_per_row];
        let row2 = &weights[(r + 2) * blocks_per_row..(r + 3) * blocks_per_row];
        let row3 = &weights[(r + 3) * blocks_per_row..(r + 4) * blocks_per_row];

        let mut a0 = 0.0f32;
        let mut a1 = 0.0f32;
        let mut a2 = 0.0f32;
        let mut a3 = 0.0f32;

        for b in 0..blocks_per_row {
            let x_tile = &x[b * QK4_0..(b + 1) * QK4_0];
            a0 += dot_block_q4_0_f32(&row0[b], x_tile);
            a1 += dot_block_q4_0_f32(&row1[b], x_tile);
            a2 += dot_block_q4_0_f32(&row2[b], x_tile);
            a3 += dot_block_q4_0_f32(&row3[b], x_tile);
        }

        out[r] = a0;
        out[r + 1] = a1;
        out[r + 2] = a2;
        out[r + 3] = a3;
        r += 4;
    }

    while r < rows {
        let row = &weights[r * blocks_per_row..(r + 1) * blocks_per_row];
        let mut acc = 0.0f32;
        for b in 0..blocks_per_row {
            let x_tile = &x[b * QK4_0..(b + 1) * QK4_0];
            acc += dot_block_q4_0_f32(&row[b], x_tile);
        }
        out[r] = acc;
        r += 1;
    }

    Ok(())
}

/// Cache-friendly 4-row-tiled fused matrix-vector multiply: `out = W_q8_0 * x`.
pub fn matvec_q8_0(
    weights: &[BlockQ8_0],
    x: &[f32],
    rows: usize,
    cols: usize,
    out: &mut [f32],
) -> Result<(), QuantError> {
    if cols % QK8_0 != 0 {
        return Err(QuantError::UnalignedLength {
            len: cols,
            block_size: QK8_0,
        });
    }
    if x.len() != cols {
        return Err(QuantError::DimensionMismatch {
            expected: cols,
            actual: x.len(),
        });
    }
    if out.len() != rows {
        return Err(QuantError::DimensionMismatch {
            expected: rows,
            actual: out.len(),
        });
    }
    let blocks_per_row = cols / QK8_0;
    let expected_blocks = rows
        .checked_mul(blocks_per_row)
        .ok_or(QuantError::Overflow)?;
    if weights.len() != expected_blocks {
        return Err(QuantError::DimensionMismatch {
            expected: expected_blocks,
            actual: weights.len(),
        });
    }

    let mut r = 0usize;
    while r + 4 <= rows {
        let row0 = &weights[r * blocks_per_row..(r + 1) * blocks_per_row];
        let row1 = &weights[(r + 1) * blocks_per_row..(r + 2) * blocks_per_row];
        let row2 = &weights[(r + 2) * blocks_per_row..(r + 3) * blocks_per_row];
        let row3 = &weights[(r + 3) * blocks_per_row..(r + 4) * blocks_per_row];

        let mut a0 = 0.0f32;
        let mut a1 = 0.0f32;
        let mut a2 = 0.0f32;
        let mut a3 = 0.0f32;

        for b in 0..blocks_per_row {
            let x_tile = &x[b * QK8_0..(b + 1) * QK8_0];
            a0 += dot_block_q8_0_f32(&row0[b], x_tile);
            a1 += dot_block_q8_0_f32(&row1[b], x_tile);
            a2 += dot_block_q8_0_f32(&row2[b], x_tile);
            a3 += dot_block_q8_0_f32(&row3[b], x_tile);
        }

        out[r] = a0;
        out[r + 1] = a1;
        out[r + 2] = a2;
        out[r + 3] = a3;
        r += 4;
    }

    while r < rows {
        let row = &weights[r * blocks_per_row..(r + 1) * blocks_per_row];
        let mut acc = 0.0f32;
        for b in 0..blocks_per_row {
            let x_tile = &x[b * QK8_0..(b + 1) * QK8_0];
            acc += dot_block_q8_0_f32(&row[b], x_tile);
        }
        out[r] = acc;
        r += 1;
    }

    Ok(())
}

/// Reference `f32` matrix-vector multiply (`out = W * x`) used for accuracy verification.
pub fn matvec_f32_ref(
    weights: &[f32],
    x: &[f32],
    rows: usize,
    cols: usize,
    out: &mut [f32],
) -> Result<(), QuantError> {
    if x.len() != cols {
        return Err(QuantError::DimensionMismatch {
            expected: cols,
            actual: x.len(),
        });
    }
    if out.len() != rows {
        return Err(QuantError::DimensionMismatch {
            expected: rows,
            actual: out.len(),
        });
    }
    let expected_weights = rows.checked_mul(cols).ok_or(QuantError::Overflow)?;
    if weights.len() != expected_weights {
        return Err(QuantError::DimensionMismatch {
            expected: expected_weights,
            actual: weights.len(),
        });
    }
    for (r, dst) in out.iter_mut().enumerate() {
        let row = &weights[r * cols..(r + 1) * cols];
        let mut sum = 0.0f64;
        for (&w, &xv) in row.iter().zip(x.iter()) {
            sum += f64::from(w) * f64::from(xv);
        }
        *dst = sum as f32;
    }
    Ok(())
}

/// Accuracy and signal-to-noise metrics comparing a quantized output against an `f32` reference.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct QuantMetrics {
    /// Signal-to-noise ratio in decibels (`10 * log10(signal_power / noise_power)`).
    pub snr_db: f32,
    /// Root-mean-square error.
    pub rmse: f32,
    /// Maximum absolute element-wise error.
    pub max_abs_err: f32,
    /// Relative L2 norm error (`||ref - approx||_2 / ||ref||_2`).
    pub rel_l2_err: f32,
}

/// Computes [`QuantMetrics`] (SNR in dB, RMSE, max abs error, relative L2 error) between
/// `reference` and `approx`.
pub fn quantization_snr(reference: &[f32], approx: &[f32]) -> Result<QuantMetrics, QuantError> {
    if reference.len() != approx.len() {
        return Err(QuantError::DimensionMismatch {
            expected: reference.len(),
            actual: approx.len(),
        });
    }
    if reference.is_empty() {
        return Ok(QuantMetrics {
            snr_db: f32::INFINITY,
            rmse: 0.0,
            max_abs_err: 0.0,
            rel_l2_err: 0.0,
        });
    }

    let mut sig_pow = 0.0f64;
    let mut noise_pow = 0.0f64;
    let mut max_abs = 0.0f64;

    for (&r, &a) in reference.iter().zip(approx.iter()) {
        let rf = f64::from(r);
        let diff = rf - f64::from(a);
        sig_pow += rf * rf;
        noise_pow += diff * diff;
        let ad = diff.abs();
        if ad > max_abs {
            max_abs = ad;
        }
    }

    let rmse = (noise_pow / reference.len() as f64).sqrt() as f32;
    let snr_db = if noise_pow == 0.0 {
        f32::INFINITY
    } else if sig_pow == 0.0 {
        f32::NEG_INFINITY
    } else {
        (10.0 * (sig_pow / noise_pow).log10()) as f32
    };
    let rel_l2_err = if sig_pow == 0.0 {
        if noise_pow == 0.0 {
            0.0
        } else {
            f32::INFINITY
        }
    } else {
        (noise_pow / sig_pow).sqrt() as f32
    };

    Ok(QuantMetrics {
        snr_db,
        rmse,
        max_abs_err: max_abs as f32,
        rel_l2_err,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Deterministic xorshift64* PRNG producing values in `[-1.0, 1.0]`.
    fn gen_weights(len: usize, seed: u64) -> Vec<f32> {
        let mut s = seed;
        let mut out = Vec::with_capacity(len);
        for _ in 0..len {
            s ^= s >> 12;
            s ^= s << 25;
            s ^= s >> 27;
            let u = s.wrapping_mul(0x2545_F491_4F6C_DD1D);
            let unit = ((u >> 40) as f32) / ((1u32 << 24) as f32); // [0, 1)
            out.push(unit * 2.0 - 1.0);
        }
        out
    }

    #[test]
    fn f16_conversion_handles_normals_subnormals_zeros_and_specials() {
        let cases = [
            0.0f32, -0.0, 1.0, -1.0, 0.5, -2.25, 65504.0, 6.1035156e-5, // min normal
            5.9604645e-8, // min subnormal (2^-24)
        ];
        for &v in &cases {
            let h = f32_to_f16(v);
            let back = f16_to_f32(h);
            assert_eq!(back.to_bits(), v.to_bits(), "f16 exact roundtrip failed for {v}");
        }
        assert!(f16_to_f32(f32_to_f16(f32::INFINITY)).is_infinite());
        assert!(f16_to_f32(f32_to_f16(f32::NEG_INFINITY)).is_sign_negative());
        assert!(f16_to_f32(f32_to_f16(f32::NAN)).is_nan());
    }

    #[test]
    fn q4_0_and_q8_0_quantize_dequantize_and_byte_roundtrip() {
        let src = gen_weights(128, 0xCAFE_BABE_1234_5678);

        let q4_blocks = quantize_q4_0(&src).unwrap();
        assert_eq!(q4_blocks.len(), 4);
        let q4_bytes: Vec<u8> = q4_blocks.iter().flat_map(|b| b.to_bytes()).collect();
        let q4_decoded = BlockQ4_0::vec_from_bytes(&q4_bytes).unwrap();
        assert_eq!(q4_blocks, q4_decoded);
        let q4_deq = dequantize_q4_0(&q4_decoded);
        let m4 = quantization_snr(&src, &q4_deq).unwrap();
        assert!(m4.snr_db > 16.0, "Q4_0 SNR too low: {} dB", m4.snr_db);
        assert!(m4.rel_l2_err < 0.16, "Q4_0 rel L2 err too high: {}", m4.rel_l2_err);

        let q8_blocks = quantize_q8_0(&src).unwrap();
        assert_eq!(q8_blocks.len(), 4);
        let q8_bytes: Vec<u8> = q8_blocks.iter().flat_map(|b| b.to_bytes()).collect();
        let q8_decoded = BlockQ8_0::vec_from_bytes(&q8_bytes).unwrap();
        assert_eq!(q8_blocks, q8_decoded);
        let q8_deq = dequantize_q8_0(&q8_decoded);
        let m8 = quantization_snr(&src, &q8_deq).unwrap();
        assert!(m8.snr_db > 40.0, "Q8_0 SNR too low: {} dB", m8.snr_db);
        assert!(m8.rel_l2_err < 0.01, "Q8_0 rel L2 err too high: {}", m8.rel_l2_err);
    }

    #[test]
    fn matvec_q4_0_and_q8_0_match_f32_reference_with_bounded_error() {
        // Non-multiple-of-4 row count exercises both the 4-row tiled fast path and tail loop.
        let rows = 19;
        let cols = 128;
        let w_f32 = gen_weights(rows * cols, 0x1122_3344_5566_7788);
        let x = gen_weights(cols, 0x99AA_BBCC_DDEE_FF01);

        let mut y_ref = vec![0.0f32; rows];
        matvec_f32_ref(&w_f32, &x, rows, cols, &mut y_ref).unwrap();

        let w_q4 = quantize_q4_0(&w_f32).unwrap();
        let mut y_q4 = vec![0.0f32; rows];
        matvec_q4_0(&w_q4, &x, rows, cols, &mut y_q4).unwrap();
        let m_q4 = quantization_snr(&y_ref, &y_q4).unwrap();
        assert!(
            m_q4.snr_db > 15.0 && m_q4.rel_l2_err < 0.18,
            "matvec_q4_0 accuracy out of bounds: {m_q4:?}"
        );

        let w_q8 = quantize_q8_0(&w_f32).unwrap();
        let mut y_q8 = vec![0.0f32; rows];
        matvec_q8_0(&w_q8, &x, rows, cols, &mut y_q8).unwrap();
        let m_q8 = quantization_snr(&y_ref, &y_q8).unwrap();
        assert!(
            m_q8.snr_db > 40.0 && m_q8.rel_l2_err < 0.01,
            "matvec_q8_0 accuracy out of bounds: {m_q8:?}"
        );

        // Verify fused integer-accumulated Q4_0 x Q8_0 and Q8_0 x Q8_0 dot products match row 0.
        let x_q8 = quantize_q8_0(&x).unwrap();
        let blocks_per_row = cols / QK4_0;
        let d_q4_q8 = dot_q4_0_q8_0(&w_q4[..blocks_per_row], &x_q8).unwrap();
        let d_q8_q8 = dot_q8_0_q8_0(&w_q8[..blocks_per_row], &x_q8).unwrap();
        assert!((d_q4_q8 - y_q4[0]).abs() < 0.15);
        assert!((d_q8_q8 - y_ref[0]).abs() < 0.05);
    }

    #[test]
    fn quantized_kernels_reject_invalid_dimensions_and_handle_all_zeros_safely() {
        // Zero vector quantization must not divide by zero or produce NaN.
        let zeros = vec![0.0f32; 64];
        let z4 = quantize_q4_0(&zeros).unwrap();
        let z8 = quantize_q8_0(&zeros).unwrap();
        assert_eq!(dot_q4_0_f32(&z4, &zeros).unwrap(), 0.0);
        assert_eq!(dot_q8_0_f32(&z8, &zeros).unwrap(), 0.0);
        assert_eq!(dot_q4_0_q8_0(&z4, &z8).unwrap(), 0.0);
        assert_eq!(dot_q8_0_q8_0(&z8, &z8).unwrap(), 0.0);
        let m = quantization_snr(&zeros, &zeros).unwrap();
        assert!(m.snr_db.is_infinite() && m.snr_db.is_sign_positive());
        assert_eq!(m.rel_l2_err, 0.0);

        // Unaligned lengths and dimension mismatches return Err without panicking.
        assert!(matches!(
            quantize_q4_0(&[0.0f32; 31]),
            Err(QuantError::UnalignedLength { len: 31, block_size: 32 })
        ));
        assert!(matches!(
            quantize_q8_0(&[0.0f32; 33]),
            Err(QuantError::UnalignedLength { len: 33, block_size: 32 })
        ));
        let mut out = vec![0.0f32; 2];
        assert!(matches!(
            matvec_q4_0(&z4, &zeros, 2, 64, &mut out),
            Err(QuantError::DimensionMismatch { .. })
        ));
        assert!(matches!(
            matvec_q8_0(&z8, &[0.0f32; 32], 1, 64, &mut out[..1]),
            Err(QuantError::DimensionMismatch { .. })
        ));
        assert!(matches!(
            quantization_snr(&[1.0, 2.0], &[1.0]),
            Err(QuantError::DimensionMismatch { .. })
        ));
    }

    #[test]
    fn gguf_v3_end_to_end_q4_0_and_q8_0_tensor_load_and_matvec() {
        use crate::gguf_loader::{GgmlType, GgufBuilder, GgufFile, GgufValue};

        let rows = 8usize;
        let cols = 64usize;
        let w_f32 = gen_weights(rows * cols, 0xDEAD_BEEF_0001_0002);
        let x = gen_weights(cols, 0xFACE_FEED_0003_0004);

        let w_q4_bytes: Vec<u8> = quantize_q4_0(&w_f32)
            .unwrap()
            .into_iter()
            .flat_map(BlockQ4_0::to_bytes)
            .collect();
        let w_q8_bytes: Vec<u8> = quantize_q8_0(&w_f32)
            .unwrap()
            .into_iter()
            .flat_map(BlockQ8_0::to_bytes)
            .collect();

        let gguf_bytes = GgufBuilder::new(3)
            .with_alignment(32)
            .add_metadata("general.architecture", GgufValue::String("vegavis-test".into()))
            .add_tensor("layer.q4", vec![cols as u64, rows as u64], GgmlType::Q4_0, w_q4_bytes)
            .add_tensor("layer.q8", vec![cols as u64, rows as u64], GgmlType::Q8_0, w_q8_bytes)
            .build();

        let gguf = GgufFile::parse(&gguf_bytes).unwrap();
        let q4_blocks = BlockQ4_0::vec_from_bytes(gguf.tensor_data(&gguf_bytes, "layer.q4").unwrap()).unwrap();
        let q8_blocks = BlockQ8_0::vec_from_bytes(gguf.tensor_data(&gguf_bytes, "layer.q8").unwrap()).unwrap();

        let mut y_ref = vec![0.0f32; rows];
        let mut y_q4 = vec![0.0f32; rows];
        let mut y_q8 = vec![0.0f32; rows];
        matvec_f32_ref(&w_f32, &x, rows, cols, &mut y_ref).unwrap();
        matvec_q4_0(&q4_blocks, &x, rows, cols, &mut y_q4).unwrap();
        matvec_q8_0(&q8_blocks, &x, rows, cols, &mut y_q8).unwrap();

        assert!(quantization_snr(&y_ref, &y_q4).unwrap().rel_l2_err < 0.18);
        assert!(quantization_snr(&y_ref, &y_q8).unwrap().rel_l2_err < 0.01);
    }
}
