// SPDX-License-Identifier: GPL-3.0-only
//! Pure-Rust GGUF v2/v3 binary container parser and Byte-Pair Encoding (BPE) tokenizer.
//!
//! Designed for zero-dependency, zero-panic local inference loading in Vegavis:
//! - Strict bounds-checked parsing of GGUF v2/v3 headers, metadata key-value tables,
//!   alignment padding, and tensor descriptor tables (`F32`, `F16`, `Q4_0`, `Q4_K`, `Q8_0`).
//! - All reads and offset calculations use checked arithmetic so truncated, corrupted,
//!   or adversarial inputs return `Err(GgufError)` without ever panicking or OOMing.
//! - Pure-Rust `BpeTokenizer` with merge-priority table, lossless byte-fallback for
//!   arbitrary UTF-8 (`<0xXX>` or direct single-byte tokens), and `BOS`/`EOS`/`EOT`
//!   special token handling.

#![allow(dead_code)]

use std::collections::{BTreeMap, HashMap};
use std::fmt;

/// 4-byte GGUF container magic (`"GGUF"`).
pub const GGUF_MAGIC: [u8; 4] = *b"GGUF";
/// Minimum supported GGUF format version.
pub const GGUF_VERSION_MIN: u32 = 2;
/// Maximum supported GGUF format version.
pub const GGUF_VERSION_MAX: u32 = 3;
/// Default tensor data alignment in bytes per GGUF specification.
pub const DEFAULT_ALIGNMENT: usize = 32;
/// Maximum supported nesting depth for GGUF array metadata values.
const MAX_ARRAY_DEPTH: usize = 8;
/// Maximum supported tensor rank (dimensions) to guard against malformed descriptors.
const MAX_TENSOR_DIMS: u32 = 8;
/// Upper bound on initial `Vec::with_capacity` pre-allocation for untrusted counts.
const MAX_PREALLOC: usize = 4096;

/// Errors returned while parsing a GGUF binary container or constructing a tokenizer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GgufError {
    /// Input buffer ended before the expected field could be read.
    UnexpectedEof,
    /// First 4 bytes did not match `b"GGUF"`.
    InvalidMagic([u8; 4]),
    /// GGUF format version is not in `2..=3`.
    UnsupportedVersion(u32),
    /// Unknown GGUF metadata value type discriminant.
    InvalidValueType(u32),
    /// Boolean metadata byte was neither `0` nor `1`.
    InvalidBool(u8),
    /// UTF-8 string validation failed.
    InvalidUtf8,
    /// Nested GGUF array exceeded `MAX_ARRAY_DEPTH`.
    ArrayNestingTooDeep,
    /// Unknown or unsupported GGML tensor quantization type discriminant.
    UnsupportedTensorType(u32),
    /// Tensor rank was zero or exceeded `MAX_TENSOR_DIMS`.
    InvalidTensorRank(u32),
    /// Tensor shape overflowed or was incompatible with its quantization block size.
    InvalidTensorShape { name: String, detail: &'static str },
    /// `general.alignment` metadata value was zero, non-power-of-two, or invalid type.
    InvalidAlignment(u64),
    /// Duplicate metadata key encountered.
    DuplicateMetadataKey(String),
    /// Duplicate tensor name encountered.
    DuplicateTensorName(String),
    /// Tensor offset was not aligned or extended past the end of the file buffer.
    TensorOutOfBounds { name: String, offset: u64, byte_size: u64 },
    /// Arithmetic overflow while computing offsets, counts, or byte sizes.
    Overflow,
    /// Requested tensor was not found in the GGUF file.
    TensorNotFound(String),
    /// Required tokenizer metadata was missing or had an unexpected type.
    InvalidTokenizerMetadata(&'static str),
}

impl fmt::Display for GgufError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnexpectedEof => write!(f, "unexpected end of GGUF buffer"),
            Self::InvalidMagic(m) => write!(f, "invalid GGUF magic: {:02x?}", m),
            Self::UnsupportedVersion(v) => write!(f, "unsupported GGUF version: {v}"),
            Self::InvalidValueType(t) => write!(f, "invalid GGUF metadata value type: {t}"),
            Self::InvalidBool(b) => write!(f, "invalid GGUF bool byte: {b}"),
            Self::InvalidUtf8 => write!(f, "invalid UTF-8 in GGUF string"),
            Self::ArrayNestingTooDeep => write!(f, "GGUF array metadata nesting too deep"),
            Self::UnsupportedTensorType(t) => write!(f, "unsupported GGML tensor type: {t}"),
            Self::InvalidTensorRank(r) => write!(f, "invalid tensor rank: {r}"),
            Self::InvalidTensorShape { name, detail } => {
                write!(f, "invalid shape for tensor '{name}': {detail}")
            }
            Self::InvalidAlignment(a) => write!(f, "invalid GGUF alignment: {a}"),
            Self::DuplicateMetadataKey(k) => write!(f, "duplicate GGUF metadata key: '{k}'"),
            Self::DuplicateTensorName(n) => write!(f, "duplicate GGUF tensor name: '{n}'"),
            Self::TensorOutOfBounds {
                name,
                offset,
                byte_size,
            } => write!(
                f,
                "tensor '{name}' out of bounds (offset={offset}, size={byte_size})"
            ),
            Self::Overflow => write!(f, "arithmetic overflow while parsing GGUF"),
            Self::TensorNotFound(n) => write!(f, "tensor not found: '{n}'"),
            Self::InvalidTokenizerMetadata(msg) => write!(f, "invalid tokenizer metadata: {msg}"),
        }
    }
}

impl std::error::Error for GgufError {}

/// Supported GGML tensor element / block quantization formats.
#[allow(non_camel_case_types)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum GgmlType {
    /// 32-bit IEEE-754 float (4 bytes per element).
    F32 = 0,
    /// 16-bit IEEE-754 float (2 bytes per element).
    F16 = 1,
    /// 4-bit block quantization: 32 weights + 1 f16 scale = 18 bytes per block.
    Q4_0 = 2,
    /// 8-bit block quantization: 32 int8 weights + 1 f16 scale = 34 bytes per block.
    Q8_0 = 8,
    /// 4-bit K-quant super-block: 256 weights = 144 bytes per super-block.
    Q4_K = 12,
}

impl GgmlType {
    /// Converts a raw GGML u32 discriminant into a [`GgmlType`].
    pub fn from_u32(raw: u32) -> Result<Self, GgufError> {
        match raw {
            0 => Ok(Self::F32),
            1 => Ok(Self::F16),
            2 => Ok(Self::Q4_0),
            8 => Ok(Self::Q8_0),
            12 => Ok(Self::Q4_K),
            other => Err(GgufError::UnsupportedTensorType(other)),
        }
    }

    /// Number of scalar elements represented by one quantization block.
    pub const fn block_size(self) -> u64 {
        match self {
            Self::F32 | Self::F16 => 1,
            Self::Q4_0 | Self::Q8_0 => 32,
            Self::Q4_K => 256,
        }
    }

    /// Encoded byte size of one quantization block.
    pub const fn type_size(self) -> u64 {
        match self {
            Self::F32 => 4,
            Self::F16 => 2,
            Self::Q4_0 => 18,
            Self::Q8_0 => 34,
            Self::Q4_K => 144,
        }
    }

    /// Computes the exact encoded byte size for `n_elements`, validating block divisibility.
    pub fn byte_size_for_elements(self, name: &str, n_elements: u64) -> Result<u64, GgufError> {
        let bs = self.block_size();
        if n_elements % bs != 0 {
            return Err(GgufError::InvalidTensorShape {
                name: name.to_string(),
                detail: "element count not divisible by quantization block size",
            });
        }
        (n_elements / bs)
            .checked_mul(self.type_size())
            .ok_or(GgufError::Overflow)
    }
}

/// Typed metadata value stored in a GGUF key-value section.
#[derive(Clone, Debug, PartialEq)]
pub enum GgufValue {
    Uint8(u8),
    Int8(i8),
    Uint16(u16),
    Int16(i16),
    Uint32(u32),
    Int32(i32),
    Float32(f32),
    Bool(bool),
    String(String),
    Array(Vec<GgufValue>),
    Uint64(u64),
    Int64(i64),
    Float64(f64),
}

impl GgufValue {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn as_u32(&self) -> Option<u32> {
        match self {
            Self::Uint32(v) => Some(*v),
            _ => None,
        }
    }

    pub fn as_u64(&self) -> Option<u64> {
        match self {
            Self::Uint64(v) => Some(*v),
            Self::Uint32(v) => Some(u64::from(*v)),
            _ => None,
        }
    }

    pub fn as_i32(&self) -> Option<i32> {
        match self {
            Self::Int32(v) => Some(*v),
            _ => None,
        }
    }

    pub fn as_f32(&self) -> Option<f32> {
        match self {
            Self::Float32(v) => Some(*v),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(v) => Some(*v),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[GgufValue]> {
        match self {
            Self::Array(items) => Some(items.as_slice()),
            _ => None,
        }
    }
}

/// Descriptor for a single tensor inside a [`GgufFile`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GgufTensorInfo {
    /// Tensor name (e.g. `"blk.0.attn_q.weight"`).
    pub name: String,
    /// Tensor dimensions in GGML order (innermost dimension first).
    pub dimensions: Vec<u64>,
    /// Quantization / storage format.
    pub ggml_type: GgmlType,
    /// Byte offset relative to [`GgufFile::data_offset`].
    pub offset: u64,
    /// Validated byte length of the tensor payload.
    pub byte_size: u64,
}

impl GgufTensorInfo {
    /// Total number of scalar elements in the tensor.
    pub fn element_count(&self) -> Result<u64, GgufError> {
        if self.dimensions.is_empty() {
            return Ok(0);
        }
        let mut total = 1u64;
        for &d in &self.dimensions {
            total = total.checked_mul(d).ok_or(GgufError::Overflow)?;
        }
        Ok(total)
    }
}

/// Parsed GGUF v2/v3 container header, metadata, and validated tensor directory.
#[derive(Clone, Debug, PartialEq)]
pub struct GgufFile {
    /// Format version (`2` or `3`).
    pub version: u32,
    /// Effective byte alignment for the tensor data section (power of two, default `32`).
    pub alignment: usize,
    /// Absolute byte offset in the source buffer where tensor data begins.
    pub data_offset: usize,
    /// Key-value metadata map.
    pub metadata: BTreeMap<String, GgufValue>,
    /// Validated tensor descriptors in file order.
    pub tensors: Vec<GgufTensorInfo>,
}

impl GgufFile {
    /// Parses and validates a GGUF v2/v3 binary buffer with zero panics.
    pub fn parse(bytes: &[u8]) -> Result<Self, GgufError> {
        let mut cursor = Cursor::new(bytes);

        let magic = cursor.read_exact_array::<4>()?;
        if magic != GGUF_MAGIC {
            return Err(GgufError::InvalidMagic(magic));
        }

        let version = cursor.read_u32()?;
        if !(GGUF_VERSION_MIN..=GGUF_VERSION_MAX).contains(&version) {
            return Err(GgufError::UnsupportedVersion(version));
        }

        let tensor_count = cursor.read_u64()?;
        let kv_count = cursor.read_u64()?;

        // Every KV entry takes at least 12 bytes (u64 key_len + u32 value_type).
        // Checking against remaining bytes prevents OOM on malicious counts.
        let kv_count_usize = usize::try_from(kv_count).map_err(|_| GgufError::UnexpectedEof)?;
        if kv_count_usize.saturating_mul(12) > cursor.remaining() {
            return Err(GgufError::UnexpectedEof);
        }

        let mut metadata = BTreeMap::new();
        for _ in 0..kv_count_usize {
            let key = cursor.read_string()?;
            let val_type = cursor.read_u32()?;
            let value = cursor.read_value(val_type, 0)?;
            if metadata.contains_key(&key) {
                return Err(GgufError::DuplicateMetadataKey(key));
            }
            metadata.insert(key, value);
        }

        // Every tensor descriptor takes at least 24 bytes (u64 name_len + u32 ndims + u32 type + u64 offset).
        let tensor_count_usize =
            usize::try_from(tensor_count).map_err(|_| GgufError::UnexpectedEof)?;
        if tensor_count_usize.saturating_mul(24) > cursor.remaining() {
            return Err(GgufError::UnexpectedEof);
        }

        let mut tensors = Vec::with_capacity(tensor_count_usize.min(MAX_PREALLOC));
        let mut seen_names = HashMap::with_capacity(tensor_count_usize.min(MAX_PREALLOC));

        for _ in 0..tensor_count_usize {
            let name = cursor.read_string()?;
            if seen_names.insert(name.clone(), ()).is_some() {
                return Err(GgufError::DuplicateTensorName(name));
            }

            let n_dims = cursor.read_u32()?;
            if n_dims == 0 || n_dims > MAX_TENSOR_DIMS {
                return Err(GgufError::InvalidTensorRank(n_dims));
            }

            let mut dimensions = Vec::with_capacity(n_dims as usize);
            let mut n_elements = 1u64;
            for _ in 0..n_dims {
                let dim = cursor.read_u64()?;
                if dim == 0 {
                    return Err(GgufError::InvalidTensorShape {
                        name: name.clone(),
                        detail: "zero-sized dimension",
                    });
                }
                n_elements = n_elements.checked_mul(dim).ok_or(GgufError::Overflow)?;
                dimensions.push(dim);
            }

            let raw_type = cursor.read_u32()?;
            let ggml_type = GgmlType::from_u32(raw_type)?;
            let offset = cursor.read_u64()?;

            // Innermost dimension must be divisible by the quantization block size.
            let bs = ggml_type.block_size();
            if dimensions[0] % bs != 0 {
                return Err(GgufError::InvalidTensorShape {
                    name,
                    detail: "innermost dimension not divisible by block size",
                });
            }
            let byte_size = ggml_type.byte_size_for_elements(&name, n_elements)?;

            tensors.push(GgufTensorInfo {
                name,
                dimensions,
                ggml_type,
                offset,
                byte_size,
            });
        }

        // Determine effective alignment from `general.alignment` (if present).
        let alignment = match metadata.get("general.alignment") {
            None => DEFAULT_ALIGNMENT,
            Some(GgufValue::Uint32(a)) => {
                let a_u64 = u64::from(*a);
                if a_u64 == 0 || !a_u64.is_power_of_two() {
                    return Err(GgufError::InvalidAlignment(a_u64));
                }
                usize::try_from(a_u64).map_err(|_| GgufError::InvalidAlignment(a_u64))?
            }
            Some(GgufValue::Uint64(a)) => {
                if *a == 0 || !a.is_power_of_two() {
                    return Err(GgufError::InvalidAlignment(*a));
                }
                usize::try_from(*a).map_err(|_| GgufError::InvalidAlignment(*a))?
            }
            Some(_) => return Err(GgufError::InvalidAlignment(0)),
        };

        let header_end = cursor.pos();
        let data_offset = align_up(header_end, alignment)?;

        if !tensors.is_empty() {
            if data_offset > bytes.len() {
                return Err(GgufError::UnexpectedEof);
            }
            let align_u64 = alignment as u64;
            for t in &tensors {
                if t.offset % align_u64 != 0 {
                    return Err(GgufError::TensorOutOfBounds {
                        name: t.name.clone(),
                        offset: t.offset,
                        byte_size: t.byte_size,
                    });
                }
                let rel_offset = usize::try_from(t.offset).map_err(|_| GgufError::Overflow)?;
                let size = usize::try_from(t.byte_size).map_err(|_| GgufError::Overflow)?;
                let start = data_offset
                    .checked_add(rel_offset)
                    .ok_or(GgufError::Overflow)?;
                let end = start.checked_add(size).ok_or(GgufError::Overflow)?;
                if end > bytes.len() {
                    return Err(GgufError::TensorOutOfBounds {
                        name: t.name.clone(),
                        offset: t.offset,
                        byte_size: t.byte_size,
                    });
                }
            }
        } else if data_offset > bytes.len() {
            // A header-only GGUF with zero tensors may omit trailing alignment padding.
            return Ok(Self {
                version,
                alignment,
                data_offset: header_end,
                metadata,
                tensors,
            });
        }

        Ok(Self {
            version,
            alignment,
            data_offset,
            metadata,
            tensors,
        })
    }

    /// Looks up a metadata entry by key.
    pub fn get_metadata(&self, key: &str) -> Option<&GgufValue> {
        self.metadata.get(key)
    }

    /// Looks up a tensor descriptor by name.
    pub fn get_tensor(&self, name: &str) -> Option<&GgufTensorInfo> {
        self.tensors.iter().find(|t| t.name == name)
    }

    /// Returns the validated raw payload slice for the named tensor from `bytes`.
    pub fn tensor_data<'a>(&self, bytes: &'a [u8], name: &str) -> Result<&'a [u8], GgufError> {
        let info = self
            .get_tensor(name)
            .ok_or_else(|| GgufError::TensorNotFound(name.to_string()))?;
        self.tensor_slice(bytes, info)
    }

    /// Returns the validated raw payload slice for a tensor descriptor from `bytes`.
    pub fn tensor_slice<'a>(
        &self,
        bytes: &'a [u8],
        info: &GgufTensorInfo,
    ) -> Result<&'a [u8], GgufError> {
        let rel_offset = usize::try_from(info.offset).map_err(|_| GgufError::Overflow)?;
        let size = usize::try_from(info.byte_size).map_err(|_| GgufError::Overflow)?;
        let start = self
            .data_offset
            .checked_add(rel_offset)
            .ok_or(GgufError::Overflow)?;
        let end = start.checked_add(size).ok_or(GgufError::Overflow)?;
        bytes.get(start..end).ok_or_else(|| GgufError::TensorOutOfBounds {
            name: info.name.clone(),
            offset: info.offset,
            byte_size: info.byte_size,
        })
    }
}

/// Checked alignment rounding helper (`alignment` must be a non-zero power of two).
fn align_up(offset: usize, alignment: usize) -> Result<usize, GgufError> {
    debug_assert!(alignment.is_power_of_two());
    let mask = alignment - 1;
    offset
        .checked_add(mask)
        .map(|v| v & !mask)
        .ok_or(GgufError::Overflow)
}

/// Bounds-checked little-endian binary reader.
struct Cursor<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn pos(&self) -> usize {
        self.pos
    }

    fn remaining(&self) -> usize {
        self.buf.len().saturating_sub(self.pos)
    }

    fn read_bytes(&mut self, n: usize) -> Result<&'a [u8], GgufError> {
        let end = self.pos.checked_add(n).ok_or(GgufError::UnexpectedEof)?;
        let slice = self
            .buf
            .get(self.pos..end)
            .ok_or(GgufError::UnexpectedEof)?;
        self.pos = end;
        Ok(slice)
    }

    fn read_exact_array<const N: usize>(&mut self) -> Result<[u8; N], GgufError> {
        let slice = self.read_bytes(N)?;
        let mut out = [0u8; N];
        out.copy_from_slice(slice);
        Ok(out)
    }

    fn read_u8(&mut self) -> Result<u8, GgufError> {
        Ok(self.read_exact_array::<1>()?[0])
    }

    fn read_i8(&mut self) -> Result<i8, GgufError> {
        Ok(i8::from_le_bytes(self.read_exact_array::<1>()?))
    }

    fn read_u16(&mut self) -> Result<u16, GgufError> {
        Ok(u16::from_le_bytes(self.read_exact_array::<2>()?))
    }

    fn read_i16(&mut self) -> Result<i16, GgufError> {
        Ok(i16::from_le_bytes(self.read_exact_array::<2>()?))
    }

    fn read_u32(&mut self) -> Result<u32, GgufError> {
        Ok(u32::from_le_bytes(self.read_exact_array::<4>()?))
    }

    fn read_i32(&mut self) -> Result<i32, GgufError> {
        Ok(i32::from_le_bytes(self.read_exact_array::<4>()?))
    }

    fn read_u64(&mut self) -> Result<u64, GgufError> {
        Ok(u64::from_le_bytes(self.read_exact_array::<8>()?))
    }

    fn read_i64(&mut self) -> Result<i64, GgufError> {
        Ok(i64::from_le_bytes(self.read_exact_array::<8>()?))
    }

    fn read_f32(&mut self) -> Result<f32, GgufError> {
        Ok(f32::from_le_bytes(self.read_exact_array::<4>()?))
    }

    fn read_f64(&mut self) -> Result<f64, GgufError> {
        Ok(f64::from_le_bytes(self.read_exact_array::<8>()?))
    }

    fn read_string(&mut self) -> Result<String, GgufError> {
        let len_u64 = self.read_u64()?;
        let len = usize::try_from(len_u64).map_err(|_| GgufError::UnexpectedEof)?;
        let raw = self.read_bytes(len)?;
        let s = std::str::from_utf8(raw).map_err(|_| GgufError::InvalidUtf8)?;
        Ok(s.to_owned())
    }

    fn read_value(&mut self, value_type: u32, depth: usize) -> Result<GgufValue, GgufError> {
        match value_type {
            0 => Ok(GgufValue::Uint8(self.read_u8()?)),
            1 => Ok(GgufValue::Int8(self.read_i8()?)),
            2 => Ok(GgufValue::Uint16(self.read_u16()?)),
            3 => Ok(GgufValue::Int16(self.read_i16()?)),
            4 => Ok(GgufValue::Uint32(self.read_u32()?)),
            5 => Ok(GgufValue::Int32(self.read_i32()?)),
            6 => Ok(GgufValue::Float32(self.read_f32()?)),
            7 => match self.read_u8()? {
                0 => Ok(GgufValue::Bool(false)),
                1 => Ok(GgufValue::Bool(true)),
                other => Err(GgufError::InvalidBool(other)),
            },
            8 => Ok(GgufValue::String(self.read_string()?)),
            9 => {
                if depth >= MAX_ARRAY_DEPTH {
                    return Err(GgufError::ArrayNestingTooDeep);
                }
                let elem_type = self.read_u32()?;
                let count_u64 = self.read_u64()?;
                let count = usize::try_from(count_u64).map_err(|_| GgufError::UnexpectedEof)?;
                let min_elem_bytes = min_value_size(elem_type)?;
                if count.saturating_mul(min_elem_bytes) > self.remaining() {
                    return Err(GgufError::UnexpectedEof);
                }
                let mut items = Vec::with_capacity(count.min(MAX_PREALLOC));
                for _ in 0..count {
                    items.push(self.read_value(elem_type, depth + 1)?);
                }
                Ok(GgufValue::Array(items))
            }
            10 => Ok(GgufValue::Uint64(self.read_u64()?)),
            11 => Ok(GgufValue::Int64(self.read_i64()?)),
            12 => Ok(GgufValue::Float64(self.read_f64()?)),
            other => Err(GgufError::InvalidValueType(other)),
        }
    }
}

/// Minimum encoded byte size for a GGUF metadata value type, used for OOM-safe pre-validation.
fn min_value_size(value_type: u32) -> Result<usize, GgufError> {
    match value_type {
        0 | 1 | 7 => Ok(1),
        2 | 3 => Ok(2),
        4 | 5 | 6 => Ok(4),
        8 | 10 | 11 | 12 => Ok(8),
        9 => Ok(12),
        other => Err(GgufError::InvalidValueType(other)),
    }
}

/// Special control token IDs used by [`BpeTokenizer`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SpecialTokens {
    /// Beginning-of-sequence token ID (e.g. `<s>` or `<|begin_of_text|>`).
    pub bos: Option<u32>,
    /// End-of-sequence token ID (e.g. `</s>` or `<|end_of_text|>`).
    pub eos: Option<u32>,
    /// End-of-turn token ID (e.g. `<|eot_id|>`).
    pub eot: Option<u32>,
}

impl SpecialTokens {
    /// Returns `true` if `id` matches any configured special token.
    pub fn is_special(self, id: u32) -> bool {
        self.bos == Some(id) || self.eos == Some(id) || self.eot == Some(id)
    }
}

/// Pure-Rust Byte-Pair Encoding (BPE) tokenizer with merge-priority table,
/// lossless byte-fallback for arbitrary UTF-8, and `BOS`/`EOS`/`EOT` special tokens.
#[derive(Clone, Debug)]
pub struct BpeTokenizer {
    /// Token ID -> raw decoded byte sequence.
    id_to_bytes: Vec<Vec<u8>>,
    /// Raw byte sequence -> token ID (first occurrence wins).
    bytes_to_id: HashMap<Vec<u8>, u32>,
    /// Merge-priority table: `(left_id, right_id) -> (rank, merged_id)`.
    merges: HashMap<(u32, u32), (u32, u32)>,
    /// Direct single-byte fallback table (`0x00..=0xFF`).
    byte_fallback: [Option<u32>; 256],
    /// Configured `BOS` / `EOS` / `EOT` token IDs.
    special: SpecialTokens,
    /// Special token surface strings sorted longest-first for atomic matching during `encode`.
    special_literals: Vec<(String, u32)>,
}

impl BpeTokenizer {
    /// Builds a BPE tokenizer from a vocabulary, ordered merge rules (lowest index = highest
    /// merge priority), and special token IDs.
    pub fn new(
        vocab: Vec<String>,
        merges: Vec<(String, String)>,
        special: SpecialTokens,
    ) -> Self {
        let mut id_to_bytes = Vec::with_capacity(vocab.len());
        let mut bytes_to_id = HashMap::with_capacity(vocab.len());
        let mut byte_fallback = [None; 256];

        for (idx, token_str) in vocab.iter().enumerate() {
            let id = idx as u32;
            if let Some(byte_val) = parse_byte_token(token_str) {
                let raw = vec![byte_val];
                id_to_bytes.push(raw.clone());
                // Prefer explicit `<0xXX>` entries as byte fallback if not already set.
                byte_fallback[byte_val as usize].get_or_insert(id);
                bytes_to_id.entry(raw).or_insert(id);
            } else {
                let raw = token_str.as_bytes().to_vec();
                if raw.len() == 1 {
                    byte_fallback[raw[0] as usize].get_or_insert(id);
                }
                id_to_bytes.push(raw.clone());
                bytes_to_id.entry(raw).or_insert(id);
            }
        }

        let mut merge_table = HashMap::with_capacity(merges.len());
        for (rank, (left_s, right_s)) in merges.into_iter().enumerate() {
            let left_bytes = token_surface_to_bytes(&left_s);
            let right_bytes = token_surface_to_bytes(&right_s);
            let Some(&left_id) = bytes_to_id.get(&left_bytes) else {
                continue;
            };
            let Some(&right_id) = bytes_to_id.get(&right_bytes) else {
                continue;
            };
            let mut combined = Vec::with_capacity(left_bytes.len() + right_bytes.len());
            combined.extend_from_slice(&left_bytes);
            combined.extend_from_slice(&right_bytes);
            let Some(&merged_id) = bytes_to_id.get(&combined) else {
                continue;
            };
            merge_table
                .entry((left_id, right_id))
                .or_insert((rank as u32, merged_id));
        }

        let mut special_literals = Vec::new();
        for maybe_id in [special.bos, special.eos, special.eot] {
            if let Some(id) = maybe_id {
                if let Some(s) = vocab.get(id as usize) {
                    if !s.is_empty() && !special_literals.iter().any(|(_, eid)| *eid == id) {
                        special_literals.push((s.clone(), id));
                    }
                }
            }
        }
        // Match longest special token literal first.
        special_literals.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then_with(|| a.1.cmp(&b.1)));

        Self {
            id_to_bytes,
            bytes_to_id,
            merges: merge_table,
            byte_fallback,
            special,
            special_literals,
        }
    }

    /// Constructs a [`BpeTokenizer`] directly from GGUF metadata keys:
    /// - `tokenizer.ggml.tokens` (required array of strings)
    /// - `tokenizer.ggml.merges` (optional array of `"left right"` strings)
    /// - `tokenizer.ggml.bos_token_id` / `eos_token_id` / `eot_token_id` (optional u32)
    pub fn from_gguf(gguf: &GgufFile) -> Result<Self, GgufError> {
        let tokens_arr = gguf
            .get_metadata("tokenizer.ggml.tokens")
            .and_then(GgufValue::as_array)
            .ok_or(GgufError::InvalidTokenizerMetadata(
                "missing tokenizer.ggml.tokens array",
            ))?;

        let mut vocab = Vec::with_capacity(tokens_arr.len());
        for val in tokens_arr {
            let s = val
                .as_str()
                .ok_or(GgufError::InvalidTokenizerMetadata(
                    "non-string entry in tokenizer.ggml.tokens",
                ))?;
            vocab.push(s.to_owned());
        }

        let mut merges = Vec::new();
        if let Some(merges_arr) = gguf
            .get_metadata("tokenizer.ggml.merges")
            .and_then(GgufValue::as_array)
        {
            merges.reserve(merges_arr.len());
            for val in merges_arr {
                let rule = val
                    .as_str()
                    .ok_or(GgufError::InvalidTokenizerMetadata(
                        "non-string entry in tokenizer.ggml.merges",
                    ))?;
                if let Some((left, right)) = rule.split_once(' ') {
                    merges.push((left.to_owned(), right.to_owned()));
                }
            }
        }

        let special = SpecialTokens {
            bos: gguf
                .get_metadata("tokenizer.ggml.bos_token_id")
                .and_then(GgufValue::as_u32),
            eos: gguf
                .get_metadata("tokenizer.ggml.eos_token_id")
                .and_then(GgufValue::as_u32),
            eot: gguf
                .get_metadata("tokenizer.ggml.eot_token_id")
                .and_then(GgufValue::as_u32),
        };

        Ok(Self::new(vocab, merges, special))
    }

    /// Returns the total vocabulary size.
    pub fn vocab_size(&self) -> usize {
        self.id_to_bytes.len()
    }

    /// Returns the configured [`SpecialTokens`].
    pub fn special_tokens(&self) -> SpecialTokens {
        self.special
    }

    /// Encodes `text` into BPE token IDs without prepending `BOS` or appending `EOS`.
    pub fn encode(&self, text: &str) -> Vec<u32> {
        self.encode_with_special(text, false, false)
    }

    /// Encodes `text` into BPE token IDs, optionally bracketing with `BOS` and `EOS`.
    ///
    /// Inline special token literals (e.g. `<|eot_id|>`) are emitted atomically without
    /// being split by BPE merges. Any byte sequence not covered by merges falls back
    /// losslessly to the byte-fallback table.
    pub fn encode_with_special(&self, text: &str, add_bos: bool, add_eos: bool) -> Vec<u32> {
        let mut out = Vec::new();
        if add_bos {
            if let Some(bos) = self.special.bos {
                out.push(bos);
            }
        }

        let mut rest = text;
        while !rest.is_empty() {
            if let Some((pos, len, special_id)) = self.find_next_special(rest) {
                if pos > 0 {
                    self.encode_bpe_segment(&rest[..pos], &mut out);
                }
                out.push(special_id);
                rest = &rest[pos + len..];
            } else {
                self.encode_bpe_segment(rest, &mut out);
                break;
            }
        }

        if add_eos {
            if let Some(eos) = self.special.eos {
                out.push(eos);
            }
        }
        out
    }

    /// Decodes token IDs back into a UTF-8 `String` (preserving special tokens).
    pub fn decode(&self, tokens: &[u32]) -> String {
        let bytes = self.decode_bytes(tokens, false);
        String::from_utf8_lossy(&bytes).into_owned()
    }

    /// Decodes token IDs back into a UTF-8 `String`, omitting `BOS`/`EOS`/`EOT` tokens.
    pub fn decode_skip_special(&self, tokens: &[u32]) -> String {
        let bytes = self.decode_bytes(tokens, true);
        String::from_utf8_lossy(&bytes).into_owned()
    }

    /// Decodes token IDs into raw bytes, optionally skipping special tokens.
    pub fn decode_bytes(&self, tokens: &[u32], skip_special: bool) -> Vec<u8> {
        let mut out = Vec::new();
        for &id in tokens {
            if skip_special && self.special.is_special(id) {
                continue;
            }
            if let Some(raw) = self.id_to_bytes.get(id as usize) {
                out.extend_from_slice(raw);
            }
        }
        out
    }

    fn find_next_special(&self, text: &str) -> Option<(usize, usize, u32)> {
        let mut best: Option<(usize, usize, u32)> = None;
        for (lit, id) in &self.special_literals {
            if let Some(pos) = text.find(lit.as_str()) {
                let candidate = (pos, lit.len(), *id);
                best = match best {
                    None => Some(candidate),
                    Some(curr)
                        if pos < curr.0 || (pos == curr.0 && lit.len() > curr.1) =>
                    {
                        Some(candidate)
                    }
                    Some(curr) => Some(curr),
                };
            }
        }
        best
    }

    fn encode_bpe_segment(&self, segment: &str, out: &mut Vec<u32>) {
        if segment.is_empty() {
            return;
        }

        // Seed with byte-level tokens (UTF-8 bytes -> direct single-byte or `<0xXX>` fallback).
        let mut work: Vec<u32> = Vec::with_capacity(segment.len());
        for &b in segment.as_bytes() {
            if let Some(id) = self.byte_fallback[b as usize] {
                work.push(id);
            } else if let Some(&id) = self.bytes_to_id.get(&[b][..]) {
                work.push(id);
            }
        }

        // Iteratively apply the highest-priority (lowest rank) adjacent merge rule.
        while work.len() >= 2 {
            let mut best_rank = u32::MAX;
            let mut best_pair = (0u32, 0u32);
            let mut best_merged = 0u32;
            let mut found = false;

            for pair in work.windows(2) {
                if let Some(&(rank, merged_id)) = self.merges.get(&(pair[0], pair[1])) {
                    if !found || rank < best_rank {
                        best_rank = rank;
                        best_pair = (pair[0], pair[1]);
                        best_merged = merged_id;
                        found = true;
                    }
                }
            }

            if !found {
                break;
            }

            let mut next = Vec::with_capacity(work.len());
            let mut i = 0usize;
            while i < work.len() {
                if i + 1 < work.len() && work[i] == best_pair.0 && work[i + 1] == best_pair.1 {
                    next.push(best_merged);
                    i += 2;
                } else {
                    next.push(work[i]);
                    i += 1;
                }
            }
            work = next;
        }

        out.extend_from_slice(&work);
    }
}

/// Parses a SentencePiece / llama.cpp byte-fallback token of the form `<0xHH>`.
fn parse_byte_token(s: &str) -> Option<u8> {
    let hex = s.strip_prefix("<0x")?.strip_suffix('>')?;
    if hex.len() != 2 {
        return None;
    }
    u8::from_str_radix(hex, 16).ok()
}

fn token_surface_to_bytes(s: &str) -> Vec<u8> {
    if let Some(b) = parse_byte_token(s) {
        vec![b]
    } else {
        s.as_bytes().to_vec()
    }
}

/// Deterministic GGUF v2/v3 binary serializer for synthetic fixtures and tooling.
#[derive(Clone, Debug)]
pub struct GgufBuilder {
    version: u32,
    alignment: usize,
    metadata: Vec<(String, GgufValue)>,
    tensors: Vec<(String, Vec<u64>, GgmlType, Vec<u8>)>,
}

impl GgufBuilder {
    pub fn new(version: u32) -> Self {
        Self {
            version,
            alignment: DEFAULT_ALIGNMENT,
            metadata: Vec::new(),
            tensors: Vec::new(),
        }
    }

    pub fn with_alignment(mut self, alignment: usize) -> Self {
        self.alignment = alignment;
        self
    }

    pub fn add_metadata(mut self, key: impl Into<String>, value: GgufValue) -> Self {
        self.metadata.push((key.into(), value));
        self
    }

    pub fn add_tensor(
        mut self,
        name: impl Into<String>,
        dimensions: Vec<u64>,
        ggml_type: GgmlType,
        payload: Vec<u8>,
    ) -> Self {
        self.tensors.push((name.into(), dimensions, ggml_type, payload));
        self
    }

    /// Serializes the GGUF container to a byte vector with properly aligned tensor payloads.
    pub fn build(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&GGUF_MAGIC);
        out.extend_from_slice(&self.version.to_le_bytes());
        out.extend_from_slice(&(self.tensors.len() as u64).to_le_bytes());
        out.extend_from_slice(&(self.metadata.len() as u64).to_le_bytes());

        for (k, v) in &self.metadata {
            write_gguf_string(&mut out, k);
            write_gguf_value(&mut out, v);
        }

        // Compute relative offsets for each tensor with alignment padding.
        let mut rel_offsets = Vec::with_capacity(self.tensors.len());
        let mut cur_rel = 0usize;
        for (_, _, _, payload) in &self.tensors {
            cur_rel = align_up(cur_rel, self.alignment).unwrap_or(cur_rel);
            rel_offsets.push(cur_rel as u64);
            cur_rel += payload.len();
        }

        for ((name, dims, ty, _), &rel_off) in self.tensors.iter().zip(rel_offsets.iter()) {
            write_gguf_string(&mut out, name);
            out.extend_from_slice(&(dims.len() as u32).to_le_bytes());
            for &d in dims {
                out.extend_from_slice(&d.to_le_bytes());
            }
            out.extend_from_slice(&(*ty as u32).to_le_bytes());
            out.extend_from_slice(&rel_off.to_le_bytes());
        }

        // Pad header to `alignment` before writing tensor payloads.
        let data_start = align_up(out.len(), self.alignment).unwrap_or(out.len());
        out.resize(data_start, 0);

        for ((_, _, _, payload), &rel_off) in self.tensors.iter().zip(rel_offsets.iter()) {
            let abs_off = data_start + rel_off as usize;
            if out.len() < abs_off {
                out.resize(abs_off, 0);
            }
            out.extend_from_slice(payload);
        }

        out
    }
}

fn write_gguf_string(out: &mut Vec<u8>, s: &str) {
    out.extend_from_slice(&(s.len() as u64).to_le_bytes());
    out.extend_from_slice(s.as_bytes());
}

fn gguf_value_type_id(v: &GgufValue) -> u32 {
    match v {
        GgufValue::Uint8(_) => 0,
        GgufValue::Int8(_) => 1,
        GgufValue::Uint16(_) => 2,
        GgufValue::Int16(_) => 3,
        GgufValue::Uint32(_) => 4,
        GgufValue::Int32(_) => 5,
        GgufValue::Float32(_) => 6,
        GgufValue::Bool(_) => 7,
        GgufValue::String(_) => 8,
        GgufValue::Array(_) => 9,
        GgufValue::Uint64(_) => 10,
        GgufValue::Int64(_) => 11,
        GgufValue::Float64(_) => 12,
    }
}

fn write_gguf_value_payload(out: &mut Vec<u8>, v: &GgufValue) {
    match v {
        GgufValue::Uint8(x) => out.push(*x),
        GgufValue::Int8(x) => out.extend_from_slice(&x.to_le_bytes()),
        GgufValue::Uint16(x) => out.extend_from_slice(&x.to_le_bytes()),
        GgufValue::Int16(x) => out.extend_from_slice(&x.to_le_bytes()),
        GgufValue::Uint32(x) => out.extend_from_slice(&x.to_le_bytes()),
        GgufValue::Int32(x) => out.extend_from_slice(&x.to_le_bytes()),
        GgufValue::Float32(x) => out.extend_from_slice(&x.to_le_bytes()),
        GgufValue::Bool(x) => out.push(u8::from(*x)),
        GgufValue::String(s) => write_gguf_string(out, s),
        GgufValue::Array(items) => {
            let elem_ty = items.first().map(gguf_value_type_id).unwrap_or(8);
            out.extend_from_slice(&elem_ty.to_le_bytes());
            out.extend_from_slice(&(items.len() as u64).to_le_bytes());
            for item in items {
                write_gguf_value_payload(out, item);
            }
        }
        GgufValue::Uint64(x) => out.extend_from_slice(&x.to_le_bytes()),
        GgufValue::Int64(x) => out.extend_from_slice(&x.to_le_bytes()),
        GgufValue::Float64(x) => out.extend_from_slice(&x.to_le_bytes()),
    }
}

fn write_gguf_value(out: &mut Vec<u8>, v: &GgufValue) {
    out.extend_from_slice(&gguf_value_type_id(v).to_le_bytes());
    write_gguf_value_payload(out, v);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_sample_gguf_v3() -> Vec<u8> {
        let q4_payload = vec![0x5Au8; 18 * 2]; // 64 Q4_0 weights (2 blocks)
        let f32_payload: Vec<u8> = [1.0f32, -2.5, 3.25, 0.5]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();

        GgufBuilder::new(3)
            .with_alignment(64)
            .add_metadata("general.architecture", GgufValue::String("llama".into()))
            .add_metadata("general.alignment", GgufValue::Uint32(64))
            .add_metadata("llama.block_count", GgufValue::Uint32(16))
            .add_metadata("llama.attention.head_count", GgufValue::Uint32(8))
            .add_metadata("llama.rope.freq_base", GgufValue::Float32(10000.0))
            .add_metadata("general.quantized", GgufValue::Bool(true))
            .add_tensor("blk.0.attn_q.weight", vec![32, 2], GgmlType::Q4_0, q4_payload)
            .add_tensor("output_norm.weight", vec![4], GgmlType::F32, f32_payload)
            .build()
    }

    #[test]
    fn parses_synthetic_gguf_v3_and_extracts_aligned_tensors() {
        let buf = build_sample_gguf_v3();
        let file = GgufFile::parse(&buf).expect("valid synthetic GGUF v3 should parse");

        assert_eq!(file.version, 3);
        assert_eq!(file.alignment, 64);
        assert_eq!(file.data_offset % 64, 0);
        assert_eq!(
            file.get_metadata("general.architecture")
                .and_then(GgufValue::as_str),
            Some("llama")
        );
        assert_eq!(
            file.get_metadata("llama.block_count")
                .and_then(GgufValue::as_u32),
            Some(16)
        );
        assert_eq!(
            file.get_metadata("general.quantized")
                .and_then(GgufValue::as_bool),
            Some(true)
        );
        assert_eq!(file.tensors.len(), 2);

        let q4_info = file.get_tensor("blk.0.attn_q.weight").unwrap();
        assert_eq!(q4_info.ggml_type, GgmlType::Q4_0);
        assert_eq!(q4_info.element_count().unwrap(), 64);
        assert_eq!(q4_info.byte_size, 36);
        assert_eq!(q4_info.offset % 64, 0);
        let q4_bytes = file.tensor_data(&buf, "blk.0.attn_q.weight").unwrap();
        assert_eq!(q4_bytes, &[0x5Au8; 36][..]);

        let norm_bytes = file.tensor_data(&buf, "output_norm.weight").unwrap();
        assert_eq!(norm_bytes.len(), 16);
        let first_f32 = f32::from_le_bytes(norm_bytes[0..4].try_into().unwrap());
        assert_eq!(first_f32, 1.0);
    }

    #[test]
    fn parses_gguf_v2_and_all_supported_ggml_types() {
        let buf = GgufBuilder::new(2)
            .add_tensor("t_f32", vec![4], GgmlType::F32, vec![0u8; 16])
            .add_tensor("t_f16", vec![4], GgmlType::F16, vec![0u8; 8])
            .add_tensor("t_q4_0", vec![32], GgmlType::Q4_0, vec![0u8; 18])
            .add_tensor("t_q8_0", vec![32], GgmlType::Q8_0, vec![0u8; 34])
            .add_tensor("t_q4_k", vec![256], GgmlType::Q4_K, vec![0u8; 144])
            .build();

        let file = GgufFile::parse(&buf).expect("GGUF v2 with all types should parse");
        assert_eq!(file.version, 2);
        assert_eq!(file.alignment, DEFAULT_ALIGNMENT);
        assert_eq!(file.tensors.len(), 5);
        assert_eq!(file.tensor_data(&buf, "t_q4_k").unwrap().len(), 144);
    }

    #[test]
    fn rejects_truncated_and_malformed_gguf_without_panicking() {
        let valid = build_sample_gguf_v3();

        // Every single prefix truncation must return Err, never panic.
        for cut in 0..valid.len() {
            let err = GgufFile::parse(&valid[..cut]);
            assert!(
                err.is_err(),
                "truncated GGUF at length {cut} / {} must fail",
                valid.len()
            );
        }

        // Bad magic.
        let mut bad_magic = valid.clone();
        bad_magic[0..4].copy_from_slice(b"NOPE");
        assert_eq!(
            GgufFile::parse(&bad_magic),
            Err(GgufError::InvalidMagic(*b"NOPE"))
        );

        // Unsupported version (v1 and v99).
        let mut bad_ver = valid.clone();
        bad_ver[4..8].copy_from_slice(&1u32.to_le_bytes());
        assert_eq!(
            GgufFile::parse(&bad_ver),
            Err(GgufError::UnsupportedVersion(1))
        );

        // Adversarial huge tensor & KV counts (OOM/overflow guard).
        let mut oom_attempt = Vec::new();
        oom_attempt.extend_from_slice(&GGUF_MAGIC);
        oom_attempt.extend_from_slice(&3u32.to_le_bytes());
        oom_attempt.extend_from_slice(&u64::MAX.to_le_bytes());
        oom_attempt.extend_from_slice(&u64::MAX.to_le_bytes());
        assert_eq!(GgufFile::parse(&oom_attempt), Err(GgufError::UnexpectedEof));

        // Non-power-of-two alignment metadata.
        let bad_align = GgufBuilder::new(3)
            .add_metadata("general.alignment", GgufValue::Uint32(48))
            .build();
        assert_eq!(
            GgufFile::parse(&bad_align),
            Err(GgufError::InvalidAlignment(48))
        );

        // Unaligned innermost dimension for Q4_0 (30 not divisible by 32).
        let bad_shape = GgufBuilder::new(3)
            .add_tensor("bad_q4", vec![30], GgmlType::Q4_0, vec![0u8; 18])
            .build();
        assert!(matches!(
            GgufFile::parse(&bad_shape),
            Err(GgufError::InvalidTensorShape { .. })
        ));
    }

    fn build_byte_fallback_tokenizer() -> BpeTokenizer {
        // Vocab layout:
        // 0: <s> (BOS), 1: </s> (EOS), 2: <|eot_id|> (EOT)
        // 3..=258: <0x00>..<0xFF> full byte-fallback table
        // 259+: merged subwords
        let mut vocab = vec!["<s>".to_string(), "</s>".to_string(), "<|eot_id|>".to_string()];
        for b in 0u8..=255 {
            vocab.push(format!("<0x{b:02X}>"));
        }
        let extra = [
            "he", "ll", "lo", "hel", "hell", "hello", " w", "wo", "or", "ld", "wor", "worl",
            "world", "Ve", "ga", "vi", "Vega", "Vegavis",
        ];
        for tok in extra {
            vocab.push(tok.to_string());
        }

        let merges = vec![
            ("h".into(), "e".into()),
            ("l".into(), "l".into()),
            ("he".into(), "ll".into()),
            ("hell".into(), "o".into()),
            (" ".into(), "w".into()),
            ("w".into(), "o".into()),
            ("o".into(), "r".into()),
            ("wo".into(), "r".into()),
            ("wor".into(), "l".into()),
            ("worl".into(), "d".into()),
            ("V".into(), "e".into()),
            ("g".into(), "a".into()),
            ("v".into(), "i".into()),
            ("Ve".into(), "ga".into()),
            ("Vega".into(), "vi".into()), // not in vocab -> gracefully ignored
        ];

        BpeTokenizer::new(
            vocab,
            merges,
            SpecialTokens {
                bos: Some(0),
                eos: Some(1),
                eot: Some(2),
            },
        )
    }

    #[test]
    fn bpe_encode_decode_roundtrip_with_merges_utf8_byte_fallback_and_special_tokens() {
        let tok = build_byte_fallback_tokenizer();

        // Standard ASCII with merges compresses "hello" into a single token!
        let ids_hello = tok.encode("hello");
        assert_eq!(ids_hello.len(), 1, "expected 'hello' to merge to 1 token");
        assert_eq!(tok.decode(&ids_hello), "hello");

        // Arbitrary UTF-8 (accented, CJK, emoji) round-trips losslessly via byte-fallback.
        let sample = "hello world! Café 🚀 日本語 <|eot_id|> next";
        let ids = tok.encode_with_special(sample, true, true);
        assert_eq!(ids.first().copied(), Some(0)); // BOS
        assert_eq!(ids.last().copied(), Some(1)); // EOS
        assert!(ids.contains(&2), "inline <|eot_id|> must emit EOT token ID");

        assert_eq!(tok.decode(&ids), format!("<s>{sample}</s>"));
        assert_eq!(
            tok.decode_skip_special(&ids),
            "hello world! Café 🚀 日本語  next"
        );
    }

    #[test]
    fn bpe_loads_directly_from_gguf_metadata() {
        let mut tokens: Vec<GgufValue> = vec![
            GgufValue::String("<s>".into()),
            GgufValue::String("</s>".into()),
            GgufValue::String("<|eot_id|>".into()),
        ];
        for b in 0u8..=255 {
            tokens.push(GgufValue::String(format!("<0x{b:02X}>")));
        }
        tokens.push(GgufValue::String("ab".into()));
        tokens.push(GgufValue::String("abc".into()));

        let merges = vec![
            GgufValue::String("a b".into()),
            GgufValue::String("ab c".into()),
        ];

        let buf = GgufBuilder::new(3)
            .add_metadata("tokenizer.ggml.tokens", GgufValue::Array(tokens))
            .add_metadata("tokenizer.ggml.merges", GgufValue::Array(merges))
            .add_metadata("tokenizer.ggml.bos_token_id", GgufValue::Uint32(0))
            .add_metadata("tokenizer.ggml.eos_token_id", GgufValue::Uint32(1))
            .add_metadata("tokenizer.ggml.eot_token_id", GgufValue::Uint32(2))
            .build();

        let gguf = GgufFile::parse(&buf).unwrap();
        let tok = BpeTokenizer::from_gguf(&gguf).unwrap();
        let ids = tok.encode("abc!");
        assert_eq!(ids.len(), 2, "'abc' should merge to 1 token + '!' byte fallback");
        assert_eq!(tok.decode(&ids), "abc!");
    }
}
