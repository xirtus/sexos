// SPDX-License-Identifier: GPL-3.0-only
//! Multi-channel half-float (`f16`) / `f32` render-pass packer, lossless
//! RLE+delta serializer, Cryptomatte ID matte extractor, and Z-depth
//! alpha-over compositor for the Polyamour ↔ Splicy bridge.
//!
//! Supported AOV / render passes in [`RenderPassStack`]:
//! - [`RenderPassKind::BeautyRgba`] (4 channels: premultiplied linear RGBA)
//! - [`RenderPassKind::DepthZ`] (1 channel: linear camera-space Z depth)
//! - [`RenderPassKind::NormalWorld`] (3 channels: world-space normal XYZ)
//! - [`RenderPassKind::CryptomatteId`] (2 channels: `[id_hash_f32, coverage]`)
//! - [`RenderPassKind::MotionVector2D`] (2 channels: screen-space velocity XY)

use std::collections::BTreeMap;
use std::fmt;

/// 4-byte magic for compact SexOS Render-Pass EXR-like stacks.
pub const SXRP_MAGIC: [u8; 4] = *b"SXRP";

/// Wire-format version 1.
pub const SXRP_VERSION_V1: u16 = 1;

/// Errors returned by render-pass packing, serialization, or compositing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExrPassError {
    InvalidMagic([u8; 4]),
    UnsupportedVersion(u16),
    UnexpectedEof { needed: usize, remaining: usize },
    InvalidEnumTag { kind: &'static str, tag: u8 },
    InvalidUtf8,
    DimensionMismatch { expected: usize, actual: usize },
    CorruptRle(&'static str),
    ChecksumMismatch { expected: u32, actual: u32 },
    TrailingBytes(usize),
    InvalidStack(&'static str),
}

impl fmt::Display for ExrPassError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidMagic(m) => write!(f, "invalid SXRP magic: {:?}", m),
            Self::UnsupportedVersion(v) => write!(f, "unsupported SXRP version: {}", v),
            Self::UnexpectedEof { needed, remaining } => write!(
                f,
                "truncated SXRP buffer: needed {} bytes, only {} remaining",
                needed, remaining
            ),
            Self::InvalidEnumTag { kind, tag } => {
                write!(f, "invalid {} tag in SXRP stream: {}", kind, tag)
            }
            Self::InvalidUtf8 => write!(f, "invalid UTF-8 in SXRP manifest"),
            Self::DimensionMismatch { expected, actual } => write!(
                f,
                "render pass length mismatch: expected {} pixels, got {}",
                expected, actual
            ),
            Self::CorruptRle(msg) => write!(f, "corrupt RLE/delta stream: {}", msg),
            Self::ChecksumMismatch { expected, actual } => write!(
                f,
                "SXRP checksum mismatch: expected 0x{:08x}, got 0x{:08x}",
                expected, actual
            ),
            Self::TrailingBytes(n) => write!(f, "unexpected {} trailing bytes in SXRP stream", n),
            Self::InvalidStack(msg) => write!(f, "invalid render pass stack: {}", msg),
        }
    }
}

impl std::error::Error for ExrPassError {}

/// Storage precision for serialized render-pass channels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum PixelPrecision {
    /// IEEE-754 binary16 half-precision float (2 bytes per channel).
    HalfF16 = 0,
    /// IEEE-754 binary32 single-precision float (4 bytes per channel).
    FloatF32 = 1,
}

impl PixelPrecision {
    pub fn elem_bytes(self) -> usize {
        match self {
            Self::HalfF16 => 2,
            Self::FloatF32 => 4,
        }
    }

    pub fn from_u8(tag: u8) -> Result<Self, ExrPassError> {
        match tag {
            0 => Ok(Self::HalfF16),
            1 => Ok(Self::FloatF32),
            _ => Err(ExrPassError::InvalidEnumTag {
                kind: "PixelPrecision",
                tag,
            }),
        }
    }
}

/// Render-pass AOV channel kind inside [`RenderPassStack`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum RenderPassKind {
    BeautyRgba = 0,
    DepthZ = 1,
    NormalWorld = 2,
    CryptomatteId = 3,
    MotionVector2D = 4,
}

impl RenderPassKind {
    pub fn channel_count(self) -> usize {
        match self {
            Self::BeautyRgba => 4,
            Self::DepthZ => 1,
            Self::NormalWorld => 3,
            Self::CryptomatteId => 2,
            Self::MotionVector2D => 2,
        }
    }

    pub fn from_u8(tag: u8) -> Result<Self, ExrPassError> {
        match tag {
            0 => Ok(Self::BeautyRgba),
            1 => Ok(Self::DepthZ),
            2 => Ok(Self::NormalWorld),
            3 => Ok(Self::CryptomatteId),
            4 => Ok(Self::MotionVector2D),
            _ => Err(ExrPassError::InvalidEnumTag {
                kind: "RenderPassKind",
                tag,
            }),
        }
    }
}

/// Hash algorithm used to derive Cryptomatte 32-bit object IDs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum CryptoHashAlgo {
    /// Standard Cryptomatte MurmurHash3 (32-bit, seed 0).
    MurmurHash3 = 0,
    /// Fast deterministic FNV-1a 32-bit hash.
    Fnv1a32 = 1,
}

impl CryptoHashAlgo {
    pub fn from_u8(tag: u8) -> Result<Self, ExrPassError> {
        match tag {
            0 => Ok(Self::MurmurHash3),
            1 => Ok(Self::Fnv1a32),
            _ => Err(ExrPassError::InvalidEnumTag {
                kind: "CryptoHashAlgo",
                tag,
            }),
        }
    }
}

// ---------------------------------------------------------------------------
// Cryptomatte hashing & matte extraction
// ---------------------------------------------------------------------------

/// Standard x86 32-bit MurmurHash3 (`mm3_32`).
pub fn murmurhash3_32(data: &[u8], seed: u32) -> u32 {
    const C1: u32 = 0xcc9e_2d51;
    const C2: u32 = 0x1b87_3593;

    let mut h1 = seed;
    let nblocks = data.len() / 4;

    for i in 0..nblocks {
        let off = i * 4;
        let mut k1 = u32::from_le_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]]);
        k1 = k1.wrapping_mul(C1);
        k1 = k1.rotate_left(15);
        k1 = k1.wrapping_mul(C2);

        h1 ^= k1;
        h1 = h1.rotate_left(13);
        h1 = h1.wrapping_mul(5).wrapping_add(0xe654_6b64);
    }

    let tail = &data[nblocks * 4..];
    let mut k1: u32 = 0;
    match tail.len() {
        3 => {
            k1 ^= (tail[2] as u32) << 16;
            k1 ^= (tail[1] as u32) << 8;
            k1 ^= tail[0] as u32;
            k1 = k1.wrapping_mul(C1).rotate_left(15).wrapping_mul(C2);
            h1 ^= k1;
        }
        2 => {
            k1 ^= (tail[1] as u32) << 8;
            k1 ^= tail[0] as u32;
            k1 = k1.wrapping_mul(C1).rotate_left(15).wrapping_mul(C2);
            h1 ^= k1;
        }
        1 => {
            k1 ^= tail[0] as u32;
            k1 = k1.wrapping_mul(C1).rotate_left(15).wrapping_mul(C2);
            h1 ^= k1;
        }
        _ => {}
    }

    h1 ^= data.len() as u32;
    h1 ^= h1 >> 16;
    h1 = h1.wrapping_mul(0x85eb_ca6b);
    h1 ^= h1 >> 13;
    h1 = h1.wrapping_mul(0xc2b2_ae35);
    h1 ^= h1 >> 16;
    h1
}

/// FNV-1a 32-bit hash.
pub fn fnv1a_32(data: &[u8]) -> u32 {
    let mut hash: u32 = 0x811c_9dc5;
    for &b in data {
        hash ^= b as u32;
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash
}

/// Convert a 32-bit object hash into a Cryptomatte-safe finite `f32` bit pattern.
///
/// Mirrors the Cryptomatte specification's `hash_to_float`: exponents `0`
/// (denormals/zero) and `255` (Inf/NaN) are remapped to `1` and `254` so the
/// resulting `f32` is never canonicalized or flushed to zero by FP pipelines.
pub fn hash_to_cryptomatte_f32(hash: u32) -> f32 {
    let mut exp = (hash >> 23) & 0xFF;
    let mantissa = hash & 0x007F_FFFF;
    let sign = hash & 0x8000_0000;
    if exp == 0 {
        exp = 1;
    } else if exp == 255 {
        exp = 254;
    }
    f32::from_bits(sign | (exp << 23) | mantissa)
}

/// Compute the Cryptomatte `f32` ID for an object/material name.
pub fn cryptomatte_id_for_name(name: &str, algo: CryptoHashAlgo) -> f32 {
    let raw = match algo {
        CryptoHashAlgo::MurmurHash3 => murmurhash3_32(name.as_bytes(), 0),
        CryptoHashAlgo::Fnv1a32 => fnv1a_32(name.as_bytes()),
    };
    hash_to_cryptomatte_f32(raw)
}

/// Extract a per-pixel `[0.0, 1.0]` coverage matte for a single named object
/// from a `CryptomatteId` pass (`[id_f32, coverage]`).
pub fn extract_cryptomatte_matte(
    crypto_pass: &[[f32; 2]],
    object_name: &str,
    algo: CryptoHashAlgo,
) -> Vec<f32> {
    let target_bits = cryptomatte_id_for_name(object_name, algo).to_bits();
    crypto_pass
        .iter()
        .map(|&[id, cov]| {
            if id.to_bits() == target_bits {
                cov.clamp(0.0, 1.0)
            } else {
                0.0
            }
        })
        .collect()
}

/// Extract a combined `[0.0, 1.0]` matte matching any of `object_names`.
pub fn extract_cryptomatte_matte_multi(
    crypto_pass: &[[f32; 2]],
    object_names: &[&str],
    algo: CryptoHashAlgo,
) -> Vec<f32> {
    let targets: Vec<u32> = object_names
        .iter()
        .map(|name| cryptomatte_id_for_name(name, algo).to_bits())
        .collect();
    crypto_pass
        .iter()
        .map(|&[id, cov]| {
            if targets.contains(&id.to_bits()) {
                cov.clamp(0.0, 1.0)
            } else {
                0.0
            }
        })
        .collect()
}

// ---------------------------------------------------------------------------
// IEEE-754 binary16 (f16) software conversion
// ---------------------------------------------------------------------------

/// Convert an `f32` to IEEE-754 binary16 (`u16` bits) with round-to-nearest-even.
pub fn f32_to_f16(v: f32) -> u16 {
    let bits = v.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xFF) as i32;
    let frac = bits & 0x007F_FFFF;

    if exp == 0xFF {
        // Inf or NaN
        if frac == 0 {
            return sign | 0x7C00;
        }
        let nan_payload = ((frac >> 13) as u16).max(1);
        return sign | 0x7C00 | nan_payload;
    }

    let half_exp = exp - 127 + 15;
    if half_exp >= 31 {
        // Overflow to Inf
        return sign | 0x7C00;
    }
    if half_exp <= 0 {
        // Subnormal or underflow to zero
        if half_exp < -10 {
            return sign;
        }
        let mant = frac | 0x0080_0000;
        let shift = (14 - half_exp) as u32;
        let half_frac = mant >> shift;
        let rem_mask = (1u32 << shift) - 1;
        let rem = mant & rem_mask;
        let halfway = 1u32 << (shift - 1);
        let round_up = rem > halfway || (rem == halfway && (half_frac & 1) != 0);
        return sign | ((half_frac + u32::from(round_up)) as u16);
    }

    // Normal binary16
    let half_frac = frac >> 13;
    let rem = frac & 0x1FFF;
    let round_up = rem > 0x1000 || (rem == 0x1000 && (half_frac & 1) != 0);
    let mut combined = ((half_exp as u32) << 10) | half_frac;
    if round_up {
        combined += 1;
    }
    sign | (combined as u16)
}

/// Convert IEEE-754 binary16 (`u16` bits) back to `f32`.
pub fn f16_to_f32(h: u16) -> f32 {
    let sign = ((h as u32) & 0x8000) << 16;
    let exp = ((h >> 10) & 0x1F) as u32;
    let frac = (h & 0x03FF) as u32;

    if exp == 0 {
        if frac == 0 {
            return f32::from_bits(sign);
        }
        // Subnormal binary16 -> normalize into f32
        let mut m = frac;
        let mut e: i32 = -14;
        while (m & 0x0400) == 0 {
            m <<= 1;
            e -= 1;
        }
        m &= 0x03FF;
        let f32_exp = ((e + 127) as u32) << 23;
        return f32::from_bits(sign | f32_exp | (m << 13));
    }
    if exp == 31 {
        // Inf or NaN
        return f32::from_bits(sign | 0x7F80_0000 | (frac << 13));
    }

    let f32_exp = (exp + 127 - 15) << 23;
    f32::from_bits(sign | f32_exp | (frac << 13))
}

// ---------------------------------------------------------------------------
// Lossless planar byte-delta + PackBits RLE codec
// ---------------------------------------------------------------------------

/// Compress raw little-endian channel bytes using byte-plane transpose,
/// wrapping delta prediction, and PackBits-style RLE.
pub fn compress_rle_delta(raw: &[u8], elem_bytes: usize) -> Vec<u8> {
    if raw.is_empty() {
        return Vec::new();
    }
    let stride = elem_bytes.max(1);
    let count = raw.len() / stride;

    // 1. Planar byte shuffle (groups MSBs/exponents together like OpenEXR)
    let mut shuffled = vec![0u8; raw.len()];
    let mut dst = 0;
    for byte_idx in 0..stride {
        for elem in 0..count {
            shuffled[dst] = raw[elem * stride + byte_idx];
            dst += 1;
        }
    }
    // Any trailing bytes (if raw.len() % stride != 0)
    let rem_start = count * stride;
    if rem_start < raw.len() {
        shuffled[dst..].copy_from_slice(&raw[rem_start..]);
    }

    // 2. Wrapping delta encoding
    let mut prev = 0u8;
    for b in &mut shuffled {
        let cur = *b;
        *b = cur.wrapping_sub(prev);
        prev = cur;
    }

    // 3. PackBits RLE
    let mut out = Vec::with_capacity(shuffled.len());
    let mut i = 0;
    let n = shuffled.len();
    while i < n {
        // Check for a repeat run of length >= 2
        let mut run = 1;
        while i + run < n && run < 128 && shuffled[i + run] == shuffled[i] {
            run += 1;
        }
        if run >= 2 {
            // Negative control byte: -(run - 1) in -127..=-1
            let ctrl = -((run - 1) as i8);
            out.push(ctrl as u8);
            out.push(shuffled[i]);
            i += run;
        } else {
            // Literal run up to 128 bytes, stopping before a repeat run of >= 3
            let start = i;
            let mut lit = 1;
            while i + lit < n && lit < 128 {
                if i + lit + 2 < n
                    && shuffled[i + lit] == shuffled[i + lit + 1]
                    && shuffled[i + lit] == shuffled[i + lit + 2]
                {
                    break;
                }
                lit += 1;
            }
            out.push((lit - 1) as u8);
            out.extend_from_slice(&shuffled[start..start + lit]);
            i += lit;
        }
    }
    out
}

/// Decompress a stream produced by [`compress_rle_delta`] into `expected_len` bytes.
pub fn decompress_rle_delta(
    compressed: &[u8],
    expected_len: usize,
    elem_bytes: usize,
) -> Result<Vec<u8>, ExrPassError> {
    if expected_len == 0 {
        if compressed.is_empty() {
            return Ok(Vec::new());
        }
        return Err(ExrPassError::CorruptRle(
            "non-empty stream for zero-length pass",
        ));
    }

    let mut shuffled = Vec::with_capacity(expected_len);
    let mut i = 0;
    while i < compressed.len() {
        let ctrl = compressed[i] as i8;
        i += 1;
        if ctrl == -128 {
            return Err(ExrPassError::CorruptRle("reserved RLE control byte 0x80"));
        } else if ctrl < 0 {
            let run = (-(ctrl as i32) + 1) as usize;
            if i >= compressed.len() {
                return Err(ExrPassError::UnexpectedEof {
                    needed: 1,
                    remaining: 0,
                });
            }
            let val = compressed[i];
            i += 1;
            if shuffled.len() + run > expected_len {
                return Err(ExrPassError::CorruptRle("RLE repeat overflows output"));
            }
            shuffled.resize(shuffled.len() + run, val);
        } else {
            let lit = (ctrl as usize) + 1;
            let rem = compressed.len() - i;
            if rem < lit {
                return Err(ExrPassError::UnexpectedEof {
                    needed: lit,
                    remaining: rem,
                });
            }
            if shuffled.len() + lit > expected_len {
                return Err(ExrPassError::CorruptRle("RLE literal overflows output"));
            }
            shuffled.extend_from_slice(&compressed[i..i + lit]);
            i += lit;
        }
    }

    if shuffled.len() != expected_len {
        return Err(ExrPassError::CorruptRle(
            "RLE decoded length did not match expected raw byte length",
        ));
    }

    // Undo wrapping delta
    let mut acc = 0u8;
    for b in &mut shuffled {
        acc = acc.wrapping_add(*b);
        *b = acc;
    }

    // Undo planar byte shuffle
    let stride = elem_bytes.max(1);
    let count = expected_len / stride;
    let mut raw = vec![0u8; expected_len];
    let mut src = 0;
    for byte_idx in 0..stride {
        for elem in 0..count {
            raw[elem * stride + byte_idx] = shuffled[src];
            src += 1;
        }
    }
    let rem_start = count * stride;
    if rem_start < expected_len {
        raw[rem_start..].copy_from_slice(&shuffled[src..]);
    }

    Ok(raw)
}

// ---------------------------------------------------------------------------
// RenderPassStack
// ---------------------------------------------------------------------------

/// Multi-channel render-pass stack for Polyamour → Splicy EXR-style exchange.
#[derive(Clone, Debug, PartialEq)]
pub struct RenderPassStack {
    pub width: u32,
    pub height: u32,
    /// Premultiplied linear RGBA beauty pass (`width * height`).
    pub beauty_rgba: Option<Vec<[f32; 4]>>,
    /// Linear camera-space Z depth (`width * height`; `+inf` for background).
    pub depth_z: Option<Vec<f32>>,
    /// World-space surface normals (`width * height`).
    pub normal_world: Option<Vec<[f32; 3]>>,
    /// Cryptomatte rank-0 object ID & coverage (`[id_f32, coverage]`, `width * height`).
    pub cryptomatte_id: Option<Vec<[f32; 2]>>,
    /// Screen-space 2D motion vectors in pixels/frame (`width * height`).
    pub motion_vector_2d: Option<Vec<[f32; 2]>>,
    /// Hash algorithm used to generate `cryptomatte_id` entries.
    pub crypto_hash_algo: CryptoHashAlgo,
    /// Manifest mapping object names to their Cryptomatte `f32` bit patterns.
    pub crypto_manifest: BTreeMap<String, u32>,
}

impl RenderPassStack {
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            beauty_rgba: None,
            depth_z: None,
            normal_world: None,
            cryptomatte_id: None,
            motion_vector_2d: None,
            crypto_hash_algo: CryptoHashAlgo::MurmurHash3,
            crypto_manifest: BTreeMap::new(),
        }
    }

    pub fn pixel_count(&self) -> usize {
        (self.width as usize).saturating_mul(self.height as usize)
    }

    pub fn set_beauty_rgba(&mut self, data: Vec<[f32; 4]>) -> Result<(), ExrPassError> {
        self.check_len(data.len())?;
        self.beauty_rgba = Some(data);
        Ok(())
    }

    pub fn set_depth_z(&mut self, data: Vec<f32>) -> Result<(), ExrPassError> {
        self.check_len(data.len())?;
        self.depth_z = Some(data);
        Ok(())
    }

    pub fn set_normal_world(&mut self, data: Vec<[f32; 3]>) -> Result<(), ExrPassError> {
        self.check_len(data.len())?;
        self.normal_world = Some(data);
        Ok(())
    }

    pub fn set_cryptomatte_id(&mut self, data: Vec<[f32; 2]>) -> Result<(), ExrPassError> {
        self.check_len(data.len())?;
        self.cryptomatte_id = Some(data);
        Ok(())
    }

    pub fn set_motion_vector_2d(&mut self, data: Vec<[f32; 2]>) -> Result<(), ExrPassError> {
        self.check_len(data.len())?;
        self.motion_vector_2d = Some(data);
        Ok(())
    }

    /// Register an object name in the Cryptomatte manifest and return its `f32` ID.
    pub fn register_crypto_object(&mut self, name: &str) -> f32 {
        let id = cryptomatte_id_for_name(name, self.crypto_hash_algo);
        self.crypto_manifest.insert(name.to_string(), id.to_bits());
        id
    }

    /// Extract a `[0.0, 1.0]` coverage matte for `object_name` from `cryptomatte_id`.
    pub fn extract_matte(&self, object_name: &str) -> Option<Vec<f32>> {
        let pass = self.cryptomatte_id.as_ref()?;
        Some(extract_cryptomatte_matte(
            pass,
            object_name,
            self.crypto_hash_algo,
        ))
    }

    fn check_len(&self, actual: usize) -> Result<(), ExrPassError> {
        let expected = self.pixel_count();
        if actual != expected {
            return Err(ExrPassError::DimensionMismatch { expected, actual });
        }
        Ok(())
    }

    /// Serialize all populated passes into the compact `SXRP` v1 binary format.
    ///
    /// `DepthZ` and `CryptomatteId` always serialize as `FloatF32` to preserve
    /// exact depth precision and 32-bit hash bit patterns; `BeautyRgba`,
    /// `NormalWorld`, and `MotionVector2D` use `color_precision`.
    pub fn serialize(&self, color_precision: PixelPrecision) -> Result<Vec<u8>, ExrPassError> {
        if self.width == 0 || self.height == 0 {
            return Err(ExrPassError::InvalidStack("dimensions must be non-zero"));
        }
        let n = self.pixel_count();

        let mut passes: Vec<(RenderPassKind, PixelPrecision, Vec<u8>)> = Vec::new();
        if let Some(ref beauty) = self.beauty_rgba {
            if beauty.len() != n {
                return Err(ExrPassError::DimensionMismatch {
                    expected: n,
                    actual: beauty.len(),
                });
            }
            let flat = beauty.iter().flat_map(|p| p.iter().copied());
            passes.push((
                RenderPassKind::BeautyRgba,
                color_precision,
                pack_floats(flat, color_precision),
            ));
        }
        if let Some(ref depth) = self.depth_z {
            if depth.len() != n {
                return Err(ExrPassError::DimensionMismatch {
                    expected: n,
                    actual: depth.len(),
                });
            }
            passes.push((
                RenderPassKind::DepthZ,
                PixelPrecision::FloatF32,
                pack_floats(depth.iter().copied(), PixelPrecision::FloatF32),
            ));
        }
        if let Some(ref normal) = self.normal_world {
            if normal.len() != n {
                return Err(ExrPassError::DimensionMismatch {
                    expected: n,
                    actual: normal.len(),
                });
            }
            let flat = normal.iter().flat_map(|p| p.iter().copied());
            passes.push((
                RenderPassKind::NormalWorld,
                color_precision,
                pack_floats(flat, color_precision),
            ));
        }
        if let Some(ref crypto) = self.cryptomatte_id {
            if crypto.len() != n {
                return Err(ExrPassError::DimensionMismatch {
                    expected: n,
                    actual: crypto.len(),
                });
            }
            let flat = crypto.iter().flat_map(|p| p.iter().copied());
            passes.push((
                RenderPassKind::CryptomatteId,
                PixelPrecision::FloatF32,
                pack_floats(flat, PixelPrecision::FloatF32),
            ));
        }
        if let Some(ref mv) = self.motion_vector_2d {
            if mv.len() != n {
                return Err(ExrPassError::DimensionMismatch {
                    expected: n,
                    actual: mv.len(),
                });
            }
            let flat = mv.iter().flat_map(|p| p.iter().copied());
            passes.push((
                RenderPassKind::MotionVector2D,
                color_precision,
                pack_floats(flat, color_precision),
            ));
        }

        if self.crypto_manifest.len() > u16::MAX as usize {
            return Err(ExrPassError::InvalidStack("crypto manifest too large"));
        }

        let mut out = Vec::with_capacity(256);
        out.extend_from_slice(&SXRP_MAGIC);
        out.extend_from_slice(&SXRP_VERSION_V1.to_le_bytes());
        out.push(self.crypto_hash_algo as u8);
        out.push(passes.len() as u8);
        out.extend_from_slice(&self.width.to_le_bytes());
        out.extend_from_slice(&self.height.to_le_bytes());

        // Manifest
        out.extend_from_slice(&(self.crypto_manifest.len() as u16).to_le_bytes());
        for (name, &bits) in &self.crypto_manifest {
            if name.len() > u16::MAX as usize {
                return Err(ExrPassError::InvalidStack("manifest name too long"));
            }
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(&bits.to_le_bytes());
        }

        // Compressed passes
        for (kind, prec, raw) in passes {
            let stride = kind.channel_count() * prec.elem_bytes();
            let compressed = compress_rle_delta(&raw, stride);
            out.push(kind as u8);
            out.push(prec as u8);
            out.extend_from_slice(&(raw.len() as u32).to_le_bytes());
            out.extend_from_slice(&(compressed.len() as u32).to_le_bytes());
            out.extend_from_slice(&compressed);
        }

        let checksum = fnv1a_32(&out);
        out.extend_from_slice(&checksum.to_le_bytes());
        Ok(out)
    }

    /// Deserialize an `SXRP` v1 binary buffer back into a [`RenderPassStack`].
    pub fn deserialize(bytes: &[u8]) -> Result<Self, ExrPassError> {
        let mut r = PassReader::new(bytes);

        let magic = r.read_fixed::<4>()?;
        if magic != SXRP_MAGIC {
            return Err(ExrPassError::InvalidMagic(magic));
        }
        let version = r.read_u16()?;
        if version != SXRP_VERSION_V1 {
            return Err(ExrPassError::UnsupportedVersion(version));
        }
        let crypto_hash_algo = CryptoHashAlgo::from_u8(r.read_u8()?)?;
        let pass_count = r.read_u8()? as usize;
        let width = r.read_u32()?;
        let height = r.read_u32()?;
        if width == 0 || height == 0 {
            return Err(ExrPassError::InvalidStack("dimensions must be non-zero"));
        }

        let mut stack = Self::new(width, height);
        stack.crypto_hash_algo = crypto_hash_algo;

        let manifest_count = r.read_u16()? as usize;
        if manifest_count.saturating_mul(6) > r.remaining() {
            return Err(ExrPassError::UnexpectedEof {
                needed: manifest_count.saturating_mul(6),
                remaining: r.remaining(),
            });
        }
        for _ in 0..manifest_count {
            let name_len = r.read_u16()? as usize;
            let name_bytes = r.read_slice(name_len)?;
            let name = std::str::from_utf8(name_bytes)
                .map_err(|_| ExrPassError::InvalidUtf8)?
                .to_string();
            let bits = r.read_u32()?;
            stack.crypto_manifest.insert(name, bits);
        }

        let pixel_count = stack.pixel_count();
        for _ in 0..pass_count {
            let kind = RenderPassKind::from_u8(r.read_u8()?)?;
            let prec = PixelPrecision::from_u8(r.read_u8()?)?;
            let raw_len = r.read_u32()? as usize;
            let comp_len = r.read_u32()? as usize;

            let expected_raw = pixel_count
                .checked_mul(kind.channel_count())
                .and_then(|c| c.checked_mul(prec.elem_bytes()))
                .ok_or(ExrPassError::InvalidStack("pass byte size overflow"))?;
            if raw_len != expected_raw {
                return Err(ExrPassError::DimensionMismatch {
                    expected: expected_raw,
                    actual: raw_len,
                });
            }

            let compressed = r.read_slice(comp_len)?;
            let stride = kind.channel_count() * prec.elem_bytes();
            let raw = decompress_rle_delta(compressed, raw_len, stride)?;
            let floats = unpack_floats(&raw, prec);

            match kind {
                RenderPassKind::BeautyRgba => {
                    let pixels = floats
                        .chunks_exact(4)
                        .map(|c| [c[0], c[1], c[2], c[3]])
                        .collect();
                    stack.beauty_rgba = Some(pixels);
                }
                RenderPassKind::DepthZ => {
                    stack.depth_z = Some(floats);
                }
                RenderPassKind::NormalWorld => {
                    let pixels = floats.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect();
                    stack.normal_world = Some(pixels);
                }
                RenderPassKind::CryptomatteId => {
                    let pixels = floats.chunks_exact(2).map(|c| [c[0], c[1]]).collect();
                    stack.cryptomatte_id = Some(pixels);
                }
                RenderPassKind::MotionVector2D => {
                    let pixels = floats.chunks_exact(2).map(|c| [c[0], c[1]]).collect();
                    stack.motion_vector_2d = Some(pixels);
                }
            }
        }

        let payload_end = r.pos;
        let expected_checksum = r.read_u32()?;
        if r.remaining() != 0 {
            return Err(ExrPassError::TrailingBytes(r.remaining()));
        }
        let actual_checksum = fnv1a_32(&bytes[..payload_end]);
        if expected_checksum != actual_checksum {
            return Err(ExrPassError::ChecksumMismatch {
                expected: expected_checksum,
                actual: actual_checksum,
            });
        }

        Ok(stack)
    }
}

// ---------------------------------------------------------------------------
// Z-depth alpha-over compositor
// ---------------------------------------------------------------------------

/// Borrowed beauty + linear Z-depth layer for depth-aware compositing.
#[derive(Clone, Copy, Debug)]
pub struct DepthCompositeFrame<'a> {
    pub width: u32,
    pub height: u32,
    /// Premultiplied linear RGBA (`width * height`).
    pub beauty_rgba: &'a [[f32; 4]],
    /// Linear camera-space Z depth (`width * height`; smaller = closer to camera).
    pub depth_z: &'a [f32],
}

/// Output of Z-depth alpha-over compositing.
#[derive(Clone, Debug, PartialEq)]
pub struct DepthCompositeResult {
    pub width: u32,
    pub height: u32,
    pub beauty_rgba: Vec<[f32; 4]>,
    pub depth_z: Vec<f32>,
}

#[inline]
fn sanitize_depth(z: f32) -> f32 {
    if z.is_nan() {
        f32::INFINITY
    } else {
        z
    }
}

/// Premultiplied Porter-Duff `front OVER back`.
#[inline]
fn premul_over(front: [f32; 4], back: [f32; 4]) -> [f32; 4] {
    let inv_a = 1.0 - front[3].clamp(0.0, 1.0);
    [
        front[0] + back[0] * inv_a,
        front[1] + back[1] * inv_a,
        front[2] + back[2] * inv_a,
        (front[3] + back[3] * inv_a).clamp(0.0, 1.0),
    ]
}

/// Composite two premultiplied RGBA layers per pixel ordered by linear Z-depth.
///
/// At each pixel, the layer with the smaller `depth_z` is placed in front and
/// blended over the farther layer via premultiplied Porter-Duff `OVER`. Ties
/// place `layer_a` in front of `layer_b`.
pub fn composite_z_alpha_over(
    layer_a: &DepthCompositeFrame<'_>,
    layer_b: &DepthCompositeFrame<'_>,
) -> Result<DepthCompositeResult, ExrPassError> {
    if layer_a.width != layer_b.width || layer_a.height != layer_b.height {
        return Err(ExrPassError::InvalidStack(
            "composited layers must have identical dimensions",
        ));
    }
    let n = (layer_a.width as usize).saturating_mul(layer_a.height as usize);
    if layer_a.beauty_rgba.len() != n
        || layer_a.depth_z.len() != n
        || layer_b.beauty_rgba.len() != n
        || layer_b.depth_z.len() != n
    {
        return Err(ExrPassError::DimensionMismatch {
            expected: n,
            actual: layer_a
                .beauty_rgba
                .len()
                .min(layer_a.depth_z.len())
                .min(layer_b.beauty_rgba.len())
                .min(layer_b.depth_z.len()),
        });
    }

    let mut out_rgba = Vec::with_capacity(n);
    let mut out_z = Vec::with_capacity(n);

    for i in 0..n {
        let za = sanitize_depth(layer_a.depth_z[i]);
        let zb = sanitize_depth(layer_b.depth_z[i]);
        let ca = layer_a.beauty_rgba[i];
        let cb = layer_b.beauty_rgba[i];

        let (front_c, front_z, back_c, back_z) = if za <= zb {
            (ca, za, cb, zb)
        } else {
            (cb, zb, ca, za)
        };

        out_rgba.push(premul_over(front_c, back_c));
        let merged_z = if front_c[3] > 0.0 {
            front_z
        } else if back_c[3] > 0.0 {
            back_z
        } else {
            f32::INFINITY
        };
        out_z.push(merged_z);
    }

    Ok(DepthCompositeResult {
        width: layer_a.width,
        height: layer_a.height,
        beauty_rgba: out_rgba,
        depth_z: out_z,
    })
}

/// Composite an arbitrary stack of premultiplied RGBA + Z-depth layers in exact
/// per-pixel front-to-back depth order.
pub fn composite_z_stack(
    layers: &[DepthCompositeFrame<'_>],
) -> Result<DepthCompositeResult, ExrPassError> {
    let first = layers
        .first()
        .ok_or(ExrPassError::InvalidStack("composite_z_stack requires >= 1 layer"))?;
    let w = first.width;
    let h = first.height;
    let n = (w as usize).saturating_mul(h as usize);

    for l in layers {
        if l.width != w || l.height != h {
            return Err(ExrPassError::InvalidStack(
                "all layers in Z-stack must share dimensions",
            ));
        }
        if l.beauty_rgba.len() != n || l.depth_z.len() != n {
            return Err(ExrPassError::DimensionMismatch {
                expected: n,
                actual: l.beauty_rgba.len().min(l.depth_z.len()),
            });
        }
    }

    let mut out_rgba = Vec::with_capacity(n);
    let mut out_z = Vec::with_capacity(n);
    let mut samples: Vec<(f32, usize, [f32; 4])> = Vec::with_capacity(layers.len());

    for i in 0..n {
        samples.clear();
        for (idx, l) in layers.iter().enumerate() {
            samples.push((sanitize_depth(l.depth_z[i]), idx, l.beauty_rgba[i]));
        }
        // Sort ascending by Z depth, preserving layer index order on ties.
        samples.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

        let mut accum = [0.0f32; 4];
        let mut front_z = f32::INFINITY;
        for &(z, _, src) in &samples {
            if src[3] > 0.0 && front_z == f32::INFINITY {
                front_z = z;
            }
            let transmittance = 1.0 - accum[3].clamp(0.0, 1.0);
            accum[0] += transmittance * src[0];
            accum[1] += transmittance * src[1];
            accum[2] += transmittance * src[2];
            accum[3] = (accum[3] + transmittance * src[3]).clamp(0.0, 1.0);
        }
        out_rgba.push(accum);
        out_z.push(front_z);
    }

    Ok(DepthCompositeResult {
        width: w,
        height: h,
        beauty_rgba: out_rgba,
        depth_z: out_z,
    })
}

// ---------------------------------------------------------------------------
// Internal packing & reader helpers
// ---------------------------------------------------------------------------

fn pack_floats(iter: impl Iterator<Item = f32>, precision: PixelPrecision) -> Vec<u8> {
    let mut out = Vec::new();
    match precision {
        PixelPrecision::HalfF16 => {
            for v in iter {
                out.extend_from_slice(&f32_to_f16(v).to_le_bytes());
            }
        }
        PixelPrecision::FloatF32 => {
            for v in iter {
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
    }
    out
}

fn unpack_floats(raw: &[u8], precision: PixelPrecision) -> Vec<f32> {
    match precision {
        PixelPrecision::HalfF16 => raw
            .chunks_exact(2)
            .map(|c| f16_to_f32(u16::from_le_bytes([c[0], c[1]])))
            .collect(),
        PixelPrecision::FloatF32 => raw
            .chunks_exact(4)
            .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect(),
    }
}

struct PassReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> PassReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    fn read_slice(&mut self, n: usize) -> Result<&'a [u8], ExrPassError> {
        let rem = self.remaining();
        if rem < n {
            return Err(ExrPassError::UnexpectedEof {
                needed: n,
                remaining: rem,
            });
        }
        let s = &self.data[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }

    fn read_fixed<const N: usize>(&mut self) -> Result<[u8; N], ExrPassError> {
        let s = self.read_slice(N)?;
        let mut arr = [0u8; N];
        arr.copy_from_slice(s);
        Ok(arr)
    }

    fn read_u8(&mut self) -> Result<u8, ExrPassError> {
        Ok(self.read_fixed::<1>()?[0])
    }

    fn read_u16(&mut self) -> Result<u16, ExrPassError> {
        Ok(u16::from_le_bytes(self.read_fixed::<2>()?))
    }

    fn read_u32(&mut self) -> Result<u32, ExrPassError> {
        Ok(u32::from_le_bytes(self.read_fixed::<4>()?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn f16_round_trip_special_and_normal_values() {
        let cases = [0.0f32, -0.0, 1.0, -1.0, 0.5, 65504.0, 0.000061035156, 3.140625];
        for v in cases {
            let h = f32_to_f16(v);
            let back = f16_to_f32(h);
            assert!(
                (back - v).abs() <= 1e-3,
                "f16 round-trip failed for {}: got {}",
                v,
                back
            );
        }
        assert!(f16_to_f32(f32_to_f16(f32::INFINITY)).is_infinite());
        assert!(f16_to_f32(f32_to_f16(f32::NEG_INFINITY)).is_infinite());
        assert!(f16_to_f32(f32_to_f16(f32::NAN)).is_nan());
    }

    #[test]
    fn cryptomatte_object_id_matte_extraction_murmur3_and_fnv1a() {
        for algo in [CryptoHashAlgo::MurmurHash3, CryptoHashAlgo::Fnv1a32] {
            let mut stack = RenderPassStack::new(4, 1);
            stack.crypto_hash_algo = algo;

            let id_logo = stack.register_crypto_object("LogoMesh_3D");
            let id_plate = stack.register_crypto_object("LowerThirdPlate");
            assert!(id_logo.is_finite());
            assert!(id_plate.is_finite());
            assert_ne!(id_logo.to_bits(), id_plate.to_bits());

            stack
                .set_cryptomatte_id(vec![
                    [id_logo, 1.0],
                    [id_logo, 0.35],
                    [id_plate, 0.9],
                    [0.0, 0.0],
                ])
                .unwrap();

            let logo_matte = stack.extract_matte("LogoMesh_3D").unwrap();
            assert_eq!(logo_matte, vec![1.0, 0.35, 0.0, 0.0]);

            let plate_matte = stack.extract_matte("LowerThirdPlate").unwrap();
            assert_eq!(plate_matte, vec![0.0, 0.0, 0.9, 0.0]);

            let combined = extract_cryptomatte_matte_multi(
                stack.cryptomatte_id.as_ref().unwrap(),
                &["LogoMesh_3D", "LowerThirdPlate"],
                algo,
            );
            assert_eq!(combined, vec![1.0, 0.35, 0.9, 0.0]);
        }

        // Verify NaN/Inf exponent remapping in hash_to_cryptomatte_f32
        assert!(hash_to_cryptomatte_f32(0x7F80_0000).is_finite()); // +Inf bits
        assert!(hash_to_cryptomatte_f32(0x7FC0_1234).is_finite()); // NaN bits
        assert!(hash_to_cryptomatte_f32(0x0000_0042).is_finite()); // subnormal bits
    }

    #[test]
    fn z_depth_alpha_over_compositing_order() {
        // 3 pixels:
        // px0: A is closer (z=2.0) with 50% premul red; B is farther (z=5.0) opaque blue.
        //      Result = A over B = [0.5, 0, 0.5, 1.0], z=2.0
        // px1: B is closer (z=1.0) with 50% premul green; A is farther (z=4.0) opaque red.
        //      Result = B over A = [0.5, 0.5, 0.0, 1.0], z=1.0
        // px2: Tie (z=3.0 == z=3.0) -> A wins as foreground.
        let a_rgba = [
            [0.5, 0.0, 0.0, 0.5],
            [1.0, 0.0, 0.0, 1.0],
            [0.0, 0.0, 0.8, 0.8],
        ];
        let a_z = [2.0, 4.0, 3.0];

        let b_rgba = [
            [0.0, 0.0, 1.0, 1.0],
            [0.0, 0.5, 0.0, 0.5],
            [0.0, 1.0, 0.0, 1.0],
        ];
        let b_z = [5.0, 1.0, 3.0];

        let fa = DepthCompositeFrame {
            width: 3,
            height: 1,
            beauty_rgba: &a_rgba,
            depth_z: &a_z,
        };
        let fb = DepthCompositeFrame {
            width: 3,
            height: 1,
            beauty_rgba: &b_rgba,
            depth_z: &b_z,
        };

        let comp = composite_z_alpha_over(&fa, &fb).unwrap();
        // px0
        assert!((comp.beauty_rgba[0][0] - 0.5).abs() < 1e-6);
        assert!((comp.beauty_rgba[0][2] - 0.5).abs() < 1e-6);
        assert!((comp.beauty_rgba[0][3] - 1.0).abs() < 1e-6);
        assert_eq!(comp.depth_z[0], 2.0);
        // px1
        assert!((comp.beauty_rgba[1][0] - 0.5).abs() < 1e-6);
        assert!((comp.beauty_rgba[1][1] - 0.5).abs() < 1e-6);
        assert!((comp.beauty_rgba[1][3] - 1.0).abs() < 1e-6);
        assert_eq!(comp.depth_z[1], 1.0);
        // px2 (tie -> A over B: green = 1.0 * (1 - 0.8) = 0.2, blue = 0.8)
        assert!((comp.beauty_rgba[2][1] - 0.2).abs() < 1e-6);
        assert!((comp.beauty_rgba[2][2] - 0.8).abs() < 1e-6);
        assert_eq!(comp.depth_z[2], 3.0);

        // Multi-layer Z-stack agrees with pairwise Z-composite
        let stacked = composite_z_stack(&[fa, fb]).unwrap();
        for i in 0..3 {
            for c in 0..4 {
                assert!((stacked.beauty_rgba[i][c] - comp.beauty_rgba[i][c]).abs() < 1e-6);
            }
            assert_eq!(stacked.depth_z[i], comp.depth_z[i]);
        }
    }

    #[test]
    fn render_pass_stack_rle_delta_round_trip_f32_and_f16() {
        let w = 8;
        let h = 4;
        let n = (w * h) as usize;
        let mut stack = RenderPassStack::new(w, h);
        let id_hero = stack.register_crypto_object("HeroTitle");

        stack
            .set_beauty_rgba(vec![[0.25, 0.5, 0.75, 1.0]; n])
            .unwrap();
        stack
            .set_depth_z((0..n).map(|i| 1.0 + i as f32 * 0.25).collect())
            .unwrap();
        stack.set_normal_world(vec![[0.0, 0.0, 1.0]; n]).unwrap();
        stack.set_cryptomatte_id(vec![[id_hero, 1.0]; n]).unwrap();
        stack
            .set_motion_vector_2d(vec![[1.5, -0.5]; n])
            .unwrap();

        // Exact lossless round-trip in FloatF32
        let bytes_f32 = stack.serialize(PixelPrecision::FloatF32).unwrap();
        let decoded_f32 = RenderPassStack::deserialize(&bytes_f32).unwrap();
        assert_eq!(decoded_f32, stack);

        // HalfF16 serialization is even more compact and preserves CryptomatteId/DepthZ losslessly
        let bytes_f16 = stack.serialize(PixelPrecision::HalfF16).unwrap();
        let decoded_f16 = RenderPassStack::deserialize(&bytes_f16).unwrap();
        assert_eq!(decoded_f16.depth_z, stack.depth_z);
        assert_eq!(decoded_f16.cryptomatte_id, stack.cryptomatte_id);
        assert_eq!(decoded_f16.beauty_rgba, stack.beauty_rgba); // exact dyadic fractions in f16
        assert_eq!(decoded_f16.crypto_manifest, stack.crypto_manifest);

        // Confirm RLE+delta actually compresses flat/uniform multi-pass data well below raw size
        let raw_bytes_estimate = n * (4 + 1 + 3 + 2 + 2) * 4;
        assert!(
            bytes_f32.len() < raw_bytes_estimate / 2,
            "expected strong RLE+delta compression: {} vs raw {}",
            bytes_f32.len(),
            raw_bytes_estimate
        );
    }

    #[test]
    fn rejects_truncated_buffers_at_every_prefix_and_corrupt_rle() {
        let mut stack = RenderPassStack::new(4, 2);
        let id = stack.register_crypto_object("Badge");
        stack.set_beauty_rgba(vec![[0.5, 0.25, 0.125, 1.0]; 8]).unwrap();
        stack.set_depth_z(vec![2.5; 8]).unwrap();
        stack.set_cryptomatte_id(vec![[id, 0.75]; 8]).unwrap();

        let bytes = stack.serialize(PixelPrecision::HalfF16).unwrap();
        for cut in 0..bytes.len() {
            let err = RenderPassStack::deserialize(&bytes[..cut])
                .expect_err("truncated SXRP buffer must fail");
            assert!(
                matches!(err, ExrPassError::UnexpectedEof { .. }),
                "expected UnexpectedEof at cut={}, got {:?}",
                cut,
                err
            );
        }

        // Corrupt RLE control byte 0x80
        assert!(matches!(
            decompress_rle_delta(&[0x80], 4, 2),
            Err(ExrPassError::CorruptRle(_))
        ));

        // Checksum tamper detection
        let mut tampered = bytes.clone();
        let mid = tampered.len() / 2;
        tampered[mid] ^= 0x55;
        let err = RenderPassStack::deserialize(&tampered).expect_err("tampered buffer must fail");
        assert!(matches!(
            err,
            ExrPassError::ChecksumMismatch { .. }
                | ExrPassError::CorruptRle(_)
                | ExrPassError::UnexpectedEof { .. }
                | ExrPassError::InvalidEnumTag { .. }
                | ExrPassError::DimensionMismatch { .. }
        ));
    }
}
