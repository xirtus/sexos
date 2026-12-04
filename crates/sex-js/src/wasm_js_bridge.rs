// SPDX-License-Identifier: GPL-3.0-only
//! `#![no_std]` + `alloc` W3C WebAssembly JavaScript Interface, `SharedArrayBuffer`, and `Atomics`.
//!
//! Implements the core browser WebAssembly/JS bridge required by WebAssembly-heavy web
//! applications (Figma, Google Meet, Photoshop Web, Discord):
//! - **Binary Magic & Section Validator ([`WasmModule`])**: Validates `\0asm` magic, version `1`,
//!   LEB128 section headers (`Custom`, `Type`, `Import`, `Function`, `Table`, `Memory`, `Global`,
//!   `Export`, `Start`, `Element`, `Code`, `Data`, `DataCount`), strict section ordering, index
//!   space bounds, and exposes `WebAssembly.validate`, `WebAssembly.compile`,
//!   `WebAssembly.Module.exports`, and `WebAssembly.Module.imports`.
//! - **[`WasmMemory`] (`WebAssembly.Memory`)**: 64 KiB page-backed linear memory with `initial`,
//!   optional `maximum`, `shared` flag, capped `grow(delta)`, and bounds-checked LE read/write.
//! - **[`WasmTable`] (`WebAssembly.Table`)**: `funcref`/`externref` table with `get`/`set`/`grow`.
//! - **[`WasmGlobal`] (`WebAssembly.Global`)**: Typed (`i32`/`i64`/`f32`/`f64`) mutable/immutable
//!   global enforcing `TypeError` on writes to immutable globals.
//! - **[`WasmInstance`] (`WebAssembly.Instance`, `instantiate`, `instantiate_streaming`)**:
//!   Validates imports against module descriptors (`LinkError` on missing/mismatched imports),
//!   binds host callbacks and module definitions, initializes active data segments, runs the
//!   optional `start` function, and executes exported functions (`call_export`).
//! - **[`SharedArrayBuffer`] & [`Atomics`]**: COOP/COEP `CrossOriginIsolated` creation gate plus
//!   `load`, `store`, `add`, `sub`, `and`, `or`, `xor`, `exchange`, `compare_exchange`,
//!   `is_lock_free`, and deterministic FIFO waiter-list `wait`/`notify`.

#![forbid(unsafe_code)]

extern crate alloc;

use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use alloc::format;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::cell::RefCell;
use core::fmt;

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

/// WebAssembly binary magic header (`\0asm`).
pub const WASM_MAGIC: [u8; 4] = *b"\0asm";

/// WebAssembly binary format version 1.
pub const WASM_VERSION: u32 = 1;

/// Size of one WebAssembly linear memory page (64 KiB).
pub const PAGE_SIZE: usize = 65_536;

/// Hard cap on wasm32 linear memory pages (65,536 pages = 4 GiB address space).
pub const MAX_WASM_PAGES: u32 = 65_536;

/// Hard cap on `WebAssembly.Table` elements.
pub const MAX_TABLE_ELEMENTS: u32 = 10_000_000;

/// Hard cap on `SharedArrayBuffer` byte length (1 GiB).
pub const MAX_SAB_BYTE_LENGTH: usize = 1024 * 1024 * 1024;

// ---------------------------------------------------------------------------
// Error Types
// ---------------------------------------------------------------------------

/// Errors raised by the WebAssembly JavaScript Interface, `SharedArrayBuffer`, and `Atomics`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WasmError {
    /// `WebAssembly.CompileError`: invalid binary magic, version, section layout, or encoding.
    CompileError(String),
    /// `WebAssembly.LinkError`: missing or incompatible import during instantiation.
    LinkError(String),
    /// `WebAssembly.RuntimeError`: trap, out-of-bounds access, or execution fault.
    RuntimeError(String),
    /// JavaScript `TypeError`: wrong value type, immutable global write, or invalid MIME type.
    TypeError(String),
    /// JavaScript `RangeError`: growth cap exceeded or out-of-range index/length.
    RangeError(String),
    /// `SecurityError`: `SharedArrayBuffer` blocked because context is not cross-origin isolated.
    SecurityError(String),
}

impl fmt::Display for WasmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CompileError(msg) => write!(f, "CompileError: {msg}"),
            Self::LinkError(msg) => write!(f, "LinkError: {msg}"),
            Self::RuntimeError(msg) => write!(f, "RuntimeError: {msg}"),
            Self::TypeError(msg) => write!(f, "TypeError: {msg}"),
            Self::RangeError(msg) => write!(f, "RangeError: {msg}"),
            Self::SecurityError(msg) => write!(f, "SecurityError: {msg}"),
        }
    }
}

// ---------------------------------------------------------------------------
// Core WebAssembly Value & Type Model
// ---------------------------------------------------------------------------

/// WebAssembly value types supported by the JS interface.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WasmValType {
    I32,
    I64,
    F32,
    F64,
    FuncRef,
    ExternRef,
}

impl WasmValType {
    fn from_byte(b: u8) -> Result<Self, WasmError> {
        match b {
            0x7F => Ok(Self::I32),
            0x7E => Ok(Self::I64),
            0x7D => Ok(Self::F32),
            0x7C => Ok(Self::F64),
            0x70 => Ok(Self::FuncRef),
            0x6F => Ok(Self::ExternRef),
            other => Err(WasmError::CompileError(format!(
                "invalid WebAssembly value type byte 0x{other:02X}"
            ))),
        }
    }
}

/// Runtime WebAssembly value exchanged across the JS boundary.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WasmValue {
    I32(i32),
    I64(i64),
    F32(f32),
    F64(f64),
    FuncRef(Option<u32>),
    ExternRef(Option<u64>),
}

impl WasmValue {
    /// Returns the static WebAssembly value type of this value.
    pub fn val_type(&self) -> WasmValType {
        match self {
            Self::I32(_) => WasmValType::I32,
            Self::I64(_) => WasmValType::I64,
            Self::F32(_) => WasmValType::F32,
            Self::F64(_) => WasmValType::F64,
            Self::FuncRef(_) => WasmValType::FuncRef,
            Self::ExternRef(_) => WasmValType::ExternRef,
        }
    }

    /// Default zero/null value for a given [`WasmValType`].
    pub fn default_for(ty: WasmValType) -> Self {
        match ty {
            WasmValType::I32 => Self::I32(0),
            WasmValType::I64 => Self::I64(0),
            WasmValType::F32 => Self::F32(0.0),
            WasmValType::F64 => Self::F64(0.0),
            WasmValType::FuncRef => Self::FuncRef(None),
            WasmValType::ExternRef => Self::ExternRef(None),
        }
    }
}

/// Function signature (`params -> results`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FuncType {
    pub params: Vec<WasmValType>,
    pub results: Vec<WasmValType>,
}

/// Resizable limits used by memories and tables.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub initial: u32,
    pub maximum: Option<u32>,
    pub shared: bool,
}

impl Limits {
    fn validate(&self, hard_cap: u32, kind: &str) -> Result<(), WasmError> {
        if self.initial > hard_cap {
            return Err(WasmError::CompileError(format!(
                "{kind} initial size {} exceeds hard cap {hard_cap}",
                self.initial
            )));
        }
        if let Some(max) = self.maximum {
            if max > hard_cap {
                return Err(WasmError::CompileError(format!(
                    "{kind} maximum size {max} exceeds hard cap {hard_cap}"
                )));
            }
            if self.initial > max {
                return Err(WasmError::CompileError(format!(
                    "{kind} initial size {} exceeds maximum {max}",
                    self.initial
                )));
            }
        } else if self.shared {
            return Err(WasmError::CompileError(format!(
                "shared {kind} must declare a maximum limit"
            )));
        }
        Ok(())
    }
}

/// Element reference type for `WebAssembly.Table`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TableElementType {
    FuncRef,
    ExternRef,
}

impl TableElementType {
    fn from_byte(b: u8) -> Result<Self, WasmError> {
        match b {
            0x70 => Ok(Self::FuncRef),
            0x6F => Ok(Self::ExternRef),
            other => Err(WasmError::CompileError(format!(
                "invalid table element type byte 0x{other:02X}"
            ))),
        }
    }

    fn val_type(self) -> WasmValType {
        match self {
            Self::FuncRef => WasmValType::FuncRef,
            Self::ExternRef => WasmValType::ExternRef,
        }
    }

    fn null_value(self) -> WasmValue {
        match self {
            Self::FuncRef => WasmValue::FuncRef(None),
            Self::ExternRef => WasmValue::ExternRef(None),
        }
    }
}

/// Static type descriptor for a WebAssembly table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TableType {
    pub element: TableElementType,
    pub limits: Limits,
}

/// Static type descriptor for a WebAssembly linear memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemoryType {
    pub limits: Limits,
}

/// Static type descriptor for a WebAssembly global.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GlobalType {
    pub val_type: WasmValType,
    pub mutable: bool,
}

/// Kind of imported or exported entity (`function`, `table`, `memory`, `global`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ExternKind {
    Function,
    Table,
    Memory,
    Global,
}

impl ExternKind {
    fn from_byte(b: u8) -> Result<Self, WasmError> {
        match b {
            0x00 => Ok(Self::Function),
            0x01 => Ok(Self::Table),
            0x02 => Ok(Self::Memory),
            0x03 => Ok(Self::Global),
            other => Err(WasmError::CompileError(format!(
                "invalid extern kind byte 0x{other:02X}"
            ))),
        }
    }
}

/// Detailed type requirement carried by an [`ImportDescriptor`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImportTypeDesc {
    Function(FuncType),
    Table(TableType),
    Memory(MemoryType),
    Global(GlobalType),
}

/// Entry returned by `WebAssembly.Module.imports(module)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportDescriptor {
    pub module: String,
    pub name: String,
    pub kind: ExternKind,
    pub type_desc: ImportTypeDesc,
}

/// Entry returned by `WebAssembly.Module.exports(module)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportDescriptor {
    pub name: String,
    pub kind: ExternKind,
    pub index: u32,
}

// ---------------------------------------------------------------------------
// Section IDs & Binary Decoder
// ---------------------------------------------------------------------------

/// WebAssembly binary section identifiers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SectionId {
    Custom = 0,
    Type = 1,
    Import = 2,
    Function = 3,
    Table = 4,
    Memory = 5,
    Global = 6,
    Export = 7,
    Start = 8,
    Element = 9,
    Code = 10,
    Data = 11,
    DataCount = 12,
}

impl SectionId {
    fn from_byte(b: u8) -> Result<Self, WasmError> {
        match b {
            0 => Ok(Self::Custom),
            1 => Ok(Self::Type),
            2 => Ok(Self::Import),
            3 => Ok(Self::Function),
            4 => Ok(Self::Table),
            5 => Ok(Self::Memory),
            6 => Ok(Self::Global),
            7 => Ok(Self::Export),
            8 => Ok(Self::Start),
            9 => Ok(Self::Element),
            10 => Ok(Self::Code),
            11 => Ok(Self::Data),
            12 => Ok(Self::DataCount),
            other => Err(WasmError::CompileError(format!(
                "unknown WebAssembly section id {other}"
            ))),
        }
    }

    /// Canonical order rank per the WebAssembly binary specification
    /// (`DataCount` (12) sits between `Element` (9) and `Code` (10)).
    fn order_rank(self) -> u8 {
        match self {
            Self::Custom => 0,
            Self::Type => 1,
            Self::Import => 2,
            Self::Function => 3,
            Self::Table => 4,
            Self::Memory => 5,
            Self::Global => 6,
            Self::Export => 7,
            Self::Start => 8,
            Self::Element => 9,
            Self::DataCount => 10,
            Self::Code => 11,
            Self::Data => 12,
        }
    }
}

/// Parsed metadata for a section present in a `.wasm` binary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SectionSummary {
    pub id: SectionId,
    pub offset: usize,
    pub size: usize,
    pub custom_name: Option<String>,
}

/// Constant initializer expression for globals and active data segments.
#[derive(Clone, Copy, Debug, PartialEq)]
enum InitExpr {
    Const(WasmValue),
    GlobalGet(u32),
}

/// Defined global in a [`WasmModule`].
#[derive(Clone, Copy, Debug, PartialEq)]
struct DefinedGlobal {
    ty: GlobalType,
    init: InitExpr,
}

/// Defined function body in a [`WasmModule`].
#[derive(Clone, Debug, PartialEq, Eq)]
struct DefinedFunction {
    type_index: u32,
    locals: Vec<WasmValType>,
    body: Vec<u8>,
}

/// Active data segment in a [`WasmModule`].
#[derive(Clone, Debug, PartialEq)]
struct ActiveDataSegment {
    memory_index: u32,
    offset: InitExpr,
    bytes: Vec<u8>,
}

/// Cursor for bounds-checked decoding of WebAssembly binary streams.
struct BinaryReader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> BinaryReader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn remaining(&self) -> usize {
        self.bytes.len().saturating_sub(self.pos)
    }

    fn is_eof(&self) -> bool {
        self.pos >= self.bytes.len()
    }

    fn read_byte(&mut self) -> Result<u8, WasmError> {
        if self.pos >= self.bytes.len() {
            return Err(WasmError::CompileError(
                "unexpected end of WebAssembly binary".to_string(),
            ));
        }
        let b = self.bytes[self.pos];
        self.pos += 1;
        Ok(b)
    }

    fn read_bytes(&mut self, len: usize) -> Result<&'a [u8], WasmError> {
        let end = self.pos.checked_add(len).ok_or_else(|| {
            WasmError::CompileError("section/payload length overflow".to_string())
        })?;
        if end > self.bytes.len() {
            return Err(WasmError::CompileError(format!(
                "truncated WebAssembly binary: need {len} bytes at offset {}, only {} left",
                self.pos,
                self.remaining()
            )));
        }
        let slice = &self.bytes[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn read_u32_leb128(&mut self) -> Result<u32, WasmError> {
        let mut result: u32 = 0;
        let mut shift: u32 = 0;
        for _ in 0..5 {
            let byte = self.read_byte()?;
            let low = (byte & 0x7F) as u32;
            if shift == 28 && (byte & 0x70) != 0 {
                return Err(WasmError::CompileError(
                    "u32 LEB128 integer overflow".to_string(),
                ));
            }
            result |= low << shift;
            if (byte & 0x80) == 0 {
                return Ok(result);
            }
            shift += 7;
        }
        Err(WasmError::CompileError(
            "u32 LEB128 representation too long".to_string(),
        ))
    }

    fn read_i32_leb128(&mut self) -> Result<i32, WasmError> {
        let mut result: i64 = 0;
        let mut shift: u32 = 0;
        for _ in 0..5 {
            let byte = self.read_byte()?;
            result |= ((byte & 0x7F) as i64) << shift;
            shift += 7;
            if (byte & 0x80) == 0 {
                if shift < 32 && (byte & 0x40) != 0 {
                    result |= !0i64 << shift;
                }
                if shift == 35 {
                    let sign_bits = byte & 0x70;
                    if sign_bits != 0x00 && sign_bits != 0x70 {
                        return Err(WasmError::CompileError(
                            "i32 LEB128 signed overflow".to_string(),
                        ));
                    }
                    // Sign-extend bit 31
                    if (byte & 0x08) != 0 {
                        result |= !0i64 << 32;
                    } else {
                        result &= 0xFFFF_FFFF;
                    }
                }
                return Ok(result as i32);
            }
        }
        Err(WasmError::CompileError(
            "i32 LEB128 representation too long".to_string(),
        ))
    }

    fn read_i64_leb128(&mut self) -> Result<i64, WasmError> {
        let mut result: i64 = 0;
        let mut shift: u32 = 0;
        for _ in 0..10 {
            let byte = self.read_byte()?;
            if shift == 63 {
                let sign_bits = byte & 0x7E;
                if sign_bits != 0x00 && sign_bits != 0x7E {
                    return Err(WasmError::CompileError(
                        "i64 LEB128 signed overflow".to_string(),
                    ));
                }
                result |= ((byte & 0x01) as i64) << 63;
                if (byte & 0x80) != 0 {
                    return Err(WasmError::CompileError(
                        "i64 LEB128 representation too long".to_string(),
                    ));
                }
                return Ok(result);
            }
            result |= ((byte & 0x7F) as i64) << shift;
            shift += 7;
            if (byte & 0x80) == 0 {
                if shift < 64 && (byte & 0x40) != 0 {
                    result |= !0i64 << shift;
                }
                return Ok(result);
            }
        }
        Err(WasmError::CompileError(
            "i64 LEB128 representation too long".to_string(),
        ))
    }

    fn read_f32_le(&mut self) -> Result<f32, WasmError> {
        let bytes = self.read_bytes(4)?;
        Ok(f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn read_f64_le(&mut self) -> Result<f64, WasmError> {
        let bytes = self.read_bytes(8)?;
        Ok(f64::from_le_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]))
    }

    fn read_name(&mut self) -> Result<String, WasmError> {
        let len = self.read_u32_leb128()? as usize;
        let raw = self.read_bytes(len)?;
        let s = core::str::from_utf8(raw).map_err(|_| {
            WasmError::CompileError("invalid UTF-8 in WebAssembly name".to_string())
        })?;
        Ok(s.to_string())
    }

    fn read_limits(&mut self, allow_shared: bool) -> Result<Limits, WasmError> {
        let flags = self.read_byte()?;
        let (has_max, shared) = match flags {
            0x00 => (false, false),
            0x01 => (true, false),
            0x03 if allow_shared => (true, true),
            0x02 if allow_shared => {
                return Err(WasmError::CompileError(
                    "shared memory limits must specify a maximum".to_string(),
                ));
            }
            other => {
                return Err(WasmError::CompileError(format!(
                    "invalid limits flag byte 0x{other:02X}"
                )));
            }
        };
        let initial = self.read_u32_leb128()?;
        let maximum = if has_max {
            Some(self.read_u32_leb128()?)
        } else {
            None
        };
        Ok(Limits {
            initial,
            maximum,
            shared,
        })
    }

    fn read_table_type(&mut self) -> Result<TableType, WasmError> {
        let element = TableElementType::from_byte(self.read_byte()?)?;
        let limits = self.read_limits(false)?;
        limits.validate(MAX_TABLE_ELEMENTS, "table")?;
        Ok(TableType { element, limits })
    }

    fn read_memory_type(&mut self) -> Result<MemoryType, WasmError> {
        let limits = self.read_limits(true)?;
        limits.validate(MAX_WASM_PAGES, "memory")?;
        Ok(MemoryType { limits })
    }

    fn read_global_type(&mut self) -> Result<GlobalType, WasmError> {
        let val_type = WasmValType::from_byte(self.read_byte()?)?;
        let mutable = match self.read_byte()? {
            0x00 => false,
            0x01 => true,
            other => {
                return Err(WasmError::CompileError(format!(
                    "invalid global mutability byte 0x{other:02X}"
                )));
            }
        };
        Ok(GlobalType { val_type, mutable })
    }

    fn read_init_expr(&mut self) -> Result<InitExpr, WasmError> {
        let opcode = self.read_byte()?;
        let expr = match opcode {
            0x41 => InitExpr::Const(WasmValue::I32(self.read_i32_leb128()?)),
            0x42 => InitExpr::Const(WasmValue::I64(self.read_i64_leb128()?)),
            0x43 => InitExpr::Const(WasmValue::F32(self.read_f32_le()?)),
            0x44 => InitExpr::Const(WasmValue::F64(self.read_f64_le()?)),
            0x23 => InitExpr::GlobalGet(self.read_u32_leb128()?),
            0xD0 => {
                let refty = TableElementType::from_byte(self.read_byte()?)?;
                InitExpr::Const(refty.null_value())
            }
            other => {
                return Err(WasmError::CompileError(format!(
                    "unsupported constant initializer opcode 0x{other:02X}"
                )));
            }
        };
        let end = self.read_byte()?;
        if end != 0x0B {
            return Err(WasmError::CompileError(format!(
                "expected 0x0B end opcode after init expression, got 0x{end:02X}"
            )));
        }
        Ok(expr)
    }
}

// ---------------------------------------------------------------------------
// WasmModule (WebAssembly.Module)
// ---------------------------------------------------------------------------

/// Validated, compiled WebAssembly module descriptor (`WebAssembly.Module`).
#[derive(Clone, Debug)]
pub struct WasmModule {
    sections: Vec<SectionSummary>,
    types: Vec<FuncType>,
    imports: Vec<ImportDescriptor>,
    imported_func_count: u32,
    defined_func_type_indices: Vec<u32>,
    defined_tables: Vec<TableType>,
    defined_memories: Vec<MemoryType>,
    defined_globals: Vec<DefinedGlobal>,
    exports: Vec<ExportDescriptor>,
    start_function: Option<u32>,
    defined_functions: Vec<DefinedFunction>,
    data_segments: Vec<ActiveDataSegment>,
}

impl WasmModule {
    /// Parses and validates a WebAssembly binary (`WebAssembly.compile`).
    pub fn compile(bytes: &[u8]) -> Result<Self, WasmError> {
        if bytes.len() < 8 {
            return Err(WasmError::CompileError(
                "WebAssembly binary shorter than 8-byte header".to_string(),
            ));
        }
        if bytes[0..4] != WASM_MAGIC {
            return Err(WasmError::CompileError(
                "invalid WebAssembly magic header (expected \\0asm)".to_string(),
            ));
        }
        let version = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
        if version != WASM_VERSION {
            return Err(WasmError::CompileError(format!(
                "unsupported WebAssembly binary version {version} (expected {WASM_VERSION})"
            )));
        }

        let mut reader = BinaryReader::new(&bytes[8..]);
        let mut sections = Vec::new();
        let mut last_order_rank: u8 = 0;

        let mut types: Vec<FuncType> = Vec::new();
        let mut imports: Vec<ImportDescriptor> = Vec::new();
        let mut imported_func_count: u32 = 0;
        let mut imported_table_count: u32 = 0;
        let mut imported_memory_count: u32 = 0;
        let mut imported_global_count: u32 = 0;

        let mut defined_func_type_indices: Vec<u32> = Vec::new();
        let mut defined_tables: Vec<TableType> = Vec::new();
        let mut defined_memories: Vec<MemoryType> = Vec::new();
        let mut defined_globals: Vec<DefinedGlobal> = Vec::new();
        let mut exports: Vec<ExportDescriptor> = Vec::new();
        let mut start_function: Option<u32> = None;
        let mut defined_functions: Vec<DefinedFunction> = Vec::new();
        let mut data_segments: Vec<ActiveDataSegment> = Vec::new();
        let mut expected_data_count: Option<u32> = None;

        while !reader.is_eof() {
            let section_offset = 8 + reader.pos;
            let raw_id = reader.read_byte()?;
            let id = SectionId::from_byte(raw_id)?;
            let size = reader.read_u32_leb128()? as usize;
            let payload = reader.read_bytes(size)?;

            if id != SectionId::Custom {
                let rank = id.order_rank();
                if rank <= last_order_rank {
                    return Err(WasmError::CompileError(format!(
                        "section {:?} (id {}) is out of order or duplicated",
                        id, raw_id
                    )));
                }
                last_order_rank = rank;
            }

            let mut sec = BinaryReader::new(payload);
            let mut custom_name = None;

            match id {
                SectionId::Custom => {
                    custom_name = Some(sec.read_name()?);
                }
                SectionId::Type => {
                    let count = sec.read_u32_leb128()?;
                    for _ in 0..count {
                        let tag = sec.read_byte()?;
                        if tag != 0x60 {
                            return Err(WasmError::CompileError(format!(
                                "expected 0x60 functype tag, got 0x{tag:02X}"
                            )));
                        }
                        let param_count = sec.read_u32_leb128()?;
                        let mut params = Vec::with_capacity(param_count as usize);
                        for _ in 0..param_count {
                            params.push(WasmValType::from_byte(sec.read_byte()?)?);
                        }
                        let result_count = sec.read_u32_leb128()?;
                        let mut results = Vec::with_capacity(result_count as usize);
                        for _ in 0..result_count {
                            results.push(WasmValType::from_byte(sec.read_byte()?)?);
                        }
                        types.push(FuncType { params, results });
                    }
                    ensure_section_consumed(&sec, id)?;
                }
                SectionId::Import => {
                    let count = sec.read_u32_leb128()?;
                    for _ in 0..count {
                        let module = sec.read_name()?;
                        let name = sec.read_name()?;
                        let kind = ExternKind::from_byte(sec.read_byte()?)?;
                        let type_desc = match kind {
                            ExternKind::Function => {
                                let type_idx = sec.read_u32_leb128()? as usize;
                                let ft = types.get(type_idx).cloned().ok_or_else(|| {
                                    WasmError::CompileError(format!(
                                        "import function references invalid type index {type_idx}"
                                    ))
                                })?;
                                imported_func_count += 1;
                                ImportTypeDesc::Function(ft)
                            }
                            ExternKind::Table => {
                                imported_table_count += 1;
                                ImportTypeDesc::Table(sec.read_table_type()?)
                            }
                            ExternKind::Memory => {
                                imported_memory_count += 1;
                                ImportTypeDesc::Memory(sec.read_memory_type()?)
                            }
                            ExternKind::Global => {
                                imported_global_count += 1;
                                ImportTypeDesc::Global(sec.read_global_type()?)
                            }
                        };
                        imports.push(ImportDescriptor {
                            module,
                            name,
                            kind,
                            type_desc,
                        });
                    }
                    ensure_section_consumed(&sec, id)?;
                }
                SectionId::Function => {
                    let count = sec.read_u32_leb128()?;
                    for _ in 0..count {
                        let type_idx = sec.read_u32_leb128()?;
                        if (type_idx as usize) >= types.len() {
                            return Err(WasmError::CompileError(format!(
                                "function references invalid type index {type_idx}"
                            )));
                        }
                        defined_func_type_indices.push(type_idx);
                    }
                    ensure_section_consumed(&sec, id)?;
                }
                SectionId::Table => {
                    let count = sec.read_u32_leb128()?;
                    for _ in 0..count {
                        defined_tables.push(sec.read_table_type()?);
                    }
                    ensure_section_consumed(&sec, id)?;
                }
                SectionId::Memory => {
                    let count = sec.read_u32_leb128()?;
                    for _ in 0..count {
                        defined_memories.push(sec.read_memory_type()?);
                    }
                    ensure_section_consumed(&sec, id)?;
                }
                SectionId::Global => {
                    let count = sec.read_u32_leb128()?;
                    for _ in 0..count {
                        let ty = sec.read_global_type()?;
                        let init = sec.read_init_expr()?;
                        if let InitExpr::Const(v) = init {
                            if v.val_type() != ty.val_type {
                                return Err(WasmError::CompileError(format!(
                                    "global initializer type {:?} does not match declared {:?}",
                                    v.val_type(),
                                    ty.val_type
                                )));
                            }
                        }
                        defined_globals.push(DefinedGlobal { ty, init });
                    }
                    ensure_section_consumed(&sec, id)?;
                }
                SectionId::Export => {
                    let count = sec.read_u32_leb128()?;
                    let mut seen_names = BTreeSet::new();
                    let total_funcs = imported_func_count + defined_func_type_indices.len() as u32;
                    let total_tables = imported_table_count + defined_tables.len() as u32;
                    let total_mems = imported_memory_count + defined_memories.len() as u32;
                    let total_globals = imported_global_count + defined_globals.len() as u32;

                    for _ in 0..count {
                        let name = sec.read_name()?;
                        if !seen_names.insert(name.clone()) {
                            return Err(WasmError::CompileError(format!(
                                "duplicate export name '{name}'"
                            )));
                        }
                        let kind = ExternKind::from_byte(sec.read_byte()?)?;
                        let index = sec.read_u32_leb128()?;
                        let limit = match kind {
                            ExternKind::Function => total_funcs,
                            ExternKind::Table => total_tables,
                            ExternKind::Memory => total_mems,
                            ExternKind::Global => total_globals,
                        };
                        if index >= limit {
                            return Err(WasmError::CompileError(format!(
                                "export '{name}' references out-of-bounds {:?} index {index} (count {limit})",
                                kind
                            )));
                        }
                        exports.push(ExportDescriptor { name, kind, index });
                    }
                    ensure_section_consumed(&sec, id)?;
                }
                SectionId::Start => {
                    let func_idx = sec.read_u32_leb128()?;
                    let total_funcs = imported_func_count + defined_func_type_indices.len() as u32;
                    if func_idx >= total_funcs {
                        return Err(WasmError::CompileError(format!(
                            "start section references out-of-bounds function index {func_idx}"
                        )));
                    }
                    let sig = resolve_func_type(
                        func_idx,
                        &imports,
                        &defined_func_type_indices,
                        &types,
                    )?;
                    if !sig.params.is_empty() || !sig.results.is_empty() {
                        return Err(WasmError::CompileError(
                            "start function must have empty signature () -> ()".to_string(),
                        ));
                    }
                    start_function = Some(func_idx);
                    ensure_section_consumed(&sec, id)?;
                }
                SectionId::Element => {
                    // Validate element segment count header is well-formed.
                    let _count = sec.read_u32_leb128()?;
                }
                SectionId::DataCount => {
                    expected_data_count = Some(sec.read_u32_leb128()?);
                    ensure_section_consumed(&sec, id)?;
                }
                SectionId::Code => {
                    let count = sec.read_u32_leb128()?;
                    if count as usize != defined_func_type_indices.len() {
                        return Err(WasmError::CompileError(format!(
                            "code section count ({count}) does not match function section count ({})",
                            defined_func_type_indices.len()
                        )));
                    }
                    for i in 0..count as usize {
                        let body_size = sec.read_u32_leb128()? as usize;
                        let body_bytes = sec.read_bytes(body_size)?;
                        let mut br = BinaryReader::new(body_bytes);
                        let local_decl_count = br.read_u32_leb128()?;
                        let mut locals = Vec::new();
                        for _ in 0..local_decl_count {
                            let n = br.read_u32_leb128()?;
                            let ty = WasmValType::from_byte(br.read_byte()?)?;
                            for _ in 0..n {
                                locals.push(ty);
                            }
                        }
                        let expr_bytes = br.read_bytes(br.remaining())?;
                        if expr_bytes.last().copied() != Some(0x0B) {
                            return Err(WasmError::CompileError(
                                "function body must end with 0x0B (end)".to_string(),
                            ));
                        }
                        defined_functions.push(DefinedFunction {
                            type_index: defined_func_type_indices[i],
                            locals,
                            body: expr_bytes.to_vec(),
                        });
                    }
                    ensure_section_consumed(&sec, id)?;
                }
                SectionId::Data => {
                    let count = sec.read_u32_leb128()?;
                    if let Some(expected) = expected_data_count {
                        if expected != count {
                            return Err(WasmError::CompileError(format!(
                                "data section count ({count}) does not match datacount ({expected})"
                            )));
                        }
                    }
                    let total_mems = imported_memory_count + defined_memories.len() as u32;
                    for _ in 0..count {
                        let mode = sec.read_u32_leb128()?;
                        match mode {
                            0 => {
                                if total_mems == 0 {
                                    return Err(WasmError::CompileError(
                                        "active data segment requires at least one memory"
                                            .to_string(),
                                    ));
                                }
                                let offset = sec.read_init_expr()?;
                                let len = sec.read_u32_leb128()? as usize;
                                let data = sec.read_bytes(len)?.to_vec();
                                data_segments.push(ActiveDataSegment {
                                    memory_index: 0,
                                    offset,
                                    bytes: data,
                                });
                            }
                            1 => {
                                // Passive segment
                                let len = sec.read_u32_leb128()? as usize;
                                let _ = sec.read_bytes(len)?;
                            }
                            2 => {
                                let memory_index = sec.read_u32_leb128()?;
                                if memory_index >= total_mems {
                                    return Err(WasmError::CompileError(format!(
                                        "active data segment references invalid memory {memory_index}"
                                    )));
                                }
                                let offset = sec.read_init_expr()?;
                                let len = sec.read_u32_leb128()? as usize;
                                let data = sec.read_bytes(len)?.to_vec();
                                data_segments.push(ActiveDataSegment {
                                    memory_index,
                                    offset,
                                    bytes: data,
                                });
                            }
                            other => {
                                return Err(WasmError::CompileError(format!(
                                    "invalid data segment mode {other}"
                                )));
                            }
                        }
                    }
                    ensure_section_consumed(&sec, id)?;
                }
            }

            sections.push(SectionSummary {
                id,
                offset: section_offset,
                size,
                custom_name,
            });
        }

        if defined_functions.len() != defined_func_type_indices.len() {
            return Err(WasmError::CompileError(format!(
                "function section declares {} functions but code section provides {}",
                defined_func_type_indices.len(),
                defined_functions.len()
            )));
        }

        Ok(Self {
            sections,
            types,
            imports,
            imported_func_count,
            defined_func_type_indices,
            defined_tables,
            defined_memories,
            defined_globals,
            exports,
            start_function,
            defined_functions,
            data_segments,
        })
    }

    /// Returns the module's export descriptors (`WebAssembly.Module.exports`).
    pub fn exports(&self) -> &[ExportDescriptor] {
        &self.exports
    }

    /// Returns the module's import descriptors (`WebAssembly.Module.imports`).
    pub fn imports(&self) -> &[ImportDescriptor] {
        &self.imports
    }

    /// Returns parsed section metadata in binary order.
    pub fn sections(&self) -> &[SectionSummary] {
        &self.sections
    }

    /// Returns the module's declared function types.
    pub fn types(&self) -> &[FuncType] {
        &self.types
    }

    /// Returns the optional start function index.
    pub fn start_function(&self) -> Option<u32> {
        self.start_function
    }

    fn func_type_for_index(&self, func_idx: u32) -> Result<&FuncType, WasmError> {
        if func_idx < self.imported_func_count {
            let mut seen = 0u32;
            for imp in &self.imports {
                if let ImportTypeDesc::Function(ref ft) = imp.type_desc {
                    if seen == func_idx {
                        return Ok(ft);
                    }
                    seen += 1;
                }
            }
        } else {
            let local_idx = (func_idx - self.imported_func_count) as usize;
            if let Some(&type_idx) = self.defined_func_type_indices.get(local_idx) {
                if let Some(ft) = self.types.get(type_idx as usize) {
                    return Ok(ft);
                }
            }
        }
        Err(WasmError::RuntimeError(format!(
            "invalid function index {func_idx}"
        )))
    }
}

fn ensure_section_consumed(sec: &BinaryReader<'_>, id: SectionId) -> Result<(), WasmError> {
    if !sec.is_eof() {
        return Err(WasmError::CompileError(format!(
            "trailing {} bytes in {:?} section",
            sec.remaining(),
            id
        )));
    }
    Ok(())
}

fn resolve_func_type<'a>(
    func_idx: u32,
    imports: &'a [ImportDescriptor],
    defined_func_type_indices: &[u32],
    types: &'a [FuncType],
) -> Result<&'a FuncType, WasmError> {
    let mut imported_funcs = 0u32;
    for imp in imports {
        if let ImportTypeDesc::Function(ref ft) = imp.type_desc {
            if imported_funcs == func_idx {
                return Ok(ft);
            }
            imported_funcs += 1;
        }
    }
    let local_idx = (func_idx - imported_funcs) as usize;
    let type_idx = *defined_func_type_indices.get(local_idx).ok_or_else(|| {
        WasmError::CompileError(format!("invalid function index {func_idx}"))
    })?;
    types
        .get(type_idx as usize)
        .ok_or_else(|| WasmError::CompileError(format!("invalid type index {type_idx}")))
}

// ---------------------------------------------------------------------------
// WebAssembly.Memory
// ---------------------------------------------------------------------------

/// Descriptor for creating a [`WasmMemory`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemoryDescriptor {
    pub initial: u32,
    pub maximum: Option<u32>,
    pub shared: bool,
}

/// WebAssembly linear memory backed by 64 KiB pages (`WebAssembly.Memory`).
#[derive(Clone, Debug)]
pub struct WasmMemory {
    data: Vec<u8>,
    pages: u32,
    maximum: Option<u32>,
    shared: bool,
}

impl WasmMemory {
    /// Creates a new linear memory with `descriptor.initial` zero-initialized 64 KiB pages.
    pub fn new(descriptor: MemoryDescriptor) -> Result<Self, WasmError> {
        if descriptor.initial > MAX_WASM_PAGES {
            return Err(WasmError::RangeError(format!(
                "initial memory pages {} exceeds MAX_WASM_PAGES ({MAX_WASM_PAGES})",
                descriptor.initial
            )));
        }
        if let Some(max) = descriptor.maximum {
            if max > MAX_WASM_PAGES {
                return Err(WasmError::RangeError(format!(
                    "maximum memory pages {max} exceeds MAX_WASM_PAGES ({MAX_WASM_PAGES})"
                )));
            }
            if descriptor.initial > max {
                return Err(WasmError::RangeError(format!(
                    "initial memory pages {} exceeds maximum ({max})",
                    descriptor.initial
                )));
            }
        } else if descriptor.shared {
            return Err(WasmError::TypeError(
                "shared WebAssembly.Memory requires a maximum page limit".to_string(),
            ));
        }

        let byte_len = (descriptor.initial as usize)
            .checked_mul(PAGE_SIZE)
            .ok_or_else(|| WasmError::RangeError("memory byte size overflow".to_string()))?;
        let mut data = Vec::new();
        data.try_reserve_exact(byte_len).map_err(|_| {
            WasmError::RangeError(format!("unable to allocate {byte_len} bytes for WasmMemory"))
        })?;
        data.resize(byte_len, 0);

        Ok(Self {
            data,
            pages: descriptor.initial,
            maximum: descriptor.maximum,
            shared: descriptor.shared,
        })
    }

    /// Current size in 64 KiB pages.
    pub fn pages(&self) -> u32 {
        self.pages
    }

    /// Current size in bytes (`pages() * PAGE_SIZE`).
    pub fn byte_len(&self) -> usize {
        self.data.len()
    }

    /// Optional declared maximum page count.
    pub fn maximum(&self) -> Option<u32> {
        self.maximum
    }

    /// Whether this memory is backed by shared memory semantics.
    pub fn is_shared(&self) -> bool {
        self.shared
    }

    /// Grows linear memory by `delta` 64 KiB pages, returning the previous page count.
    ///
    /// Enforces both the declared `maximum` (if any) and [`MAX_WASM_PAGES`].
    pub fn grow(&mut self, delta: u32) -> Result<u32, WasmError> {
        let prev = self.pages;
        let new_pages = prev.checked_add(delta).ok_or_else(|| {
            WasmError::RangeError("WebAssembly.Memory.grow page count overflow".to_string())
        })?;
        if new_pages > MAX_WASM_PAGES {
            return Err(WasmError::RangeError(format!(
                "WebAssembly.Memory.grow({delta}) would exceed MAX_WASM_PAGES ({MAX_WASM_PAGES})"
            )));
        }
        if let Some(max) = self.maximum {
            if new_pages > max {
                return Err(WasmError::RangeError(format!(
                    "WebAssembly.Memory.grow({delta}) would exceed maximum ({max} pages)"
                )));
            }
        }

        let new_byte_len = (new_pages as usize)
            .checked_mul(PAGE_SIZE)
            .ok_or_else(|| WasmError::RangeError("memory byte length overflow".to_string()))?;
        let extra = new_byte_len - self.data.len();
        self.data.try_reserve(extra).map_err(|_| {
            WasmError::RangeError("allocation failed during WebAssembly.Memory.grow".to_string())
        })?;
        self.data.resize(new_byte_len, 0);
        self.pages = new_pages;
        Ok(prev)
    }

    /// Bounds-checked slice read from linear memory.
    pub fn read_bytes(&self, offset: usize, len: usize) -> Result<&[u8], WasmError> {
        let end = offset.checked_add(len).ok_or_else(|| {
            WasmError::RuntimeError("memory read offset overflow".to_string())
        })?;
        if end > self.data.len() {
            return Err(WasmError::RuntimeError(format!(
                "out-of-bounds memory read: {offset}..{end} (len {})",
                self.data.len()
            )));
        }
        Ok(&self.data[offset..end])
    }

    /// Bounds-checked slice write into linear memory.
    pub fn write_bytes(&mut self, offset: usize, src: &[u8]) -> Result<(), WasmError> {
        let end = offset.checked_add(src.len()).ok_or_else(|| {
            WasmError::RuntimeError("memory write offset overflow".to_string())
        })?;
        if end > self.data.len() {
            return Err(WasmError::RuntimeError(format!(
                "out-of-bounds memory write: {offset}..{end} (len {})",
                self.data.len()
            )));
        }
        self.data[offset..end].copy_from_slice(src);
        Ok(())
    }

    /// Bounds-checked little-endian `u32` load.
    pub fn read_u32_le(&self, offset: usize) -> Result<u32, WasmError> {
        let b = self.read_bytes(offset, 4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    /// Bounds-checked little-endian `u32` store.
    pub fn write_u32_le(&mut self, offset: usize, value: u32) -> Result<(), WasmError> {
        self.write_bytes(offset, &value.to_le_bytes())
    }
}

// ---------------------------------------------------------------------------
// WebAssembly.Table
// ---------------------------------------------------------------------------

/// Descriptor for creating a [`WasmTable`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TableDescriptor {
    pub element: TableElementType,
    pub initial: u32,
    pub maximum: Option<u32>,
}

/// WebAssembly reference table (`WebAssembly.Table`) supporting `funcref` and `externref`.
#[derive(Clone, Debug)]
pub struct WasmTable {
    element: TableElementType,
    maximum: Option<u32>,
    entries: Vec<WasmValue>,
}

impl WasmTable {
    /// Creates a new table initialized with `initial` null references.
    pub fn new(descriptor: TableDescriptor) -> Result<Self, WasmError> {
        if descriptor.initial > MAX_TABLE_ELEMENTS {
            return Err(WasmError::RangeError(format!(
                "initial table size {} exceeds MAX_TABLE_ELEMENTS ({MAX_TABLE_ELEMENTS})",
                descriptor.initial
            )));
        }
        if let Some(max) = descriptor.maximum {
            if max > MAX_TABLE_ELEMENTS {
                return Err(WasmError::RangeError(format!(
                    "maximum table size {max} exceeds MAX_TABLE_ELEMENTS ({MAX_TABLE_ELEMENTS})"
                )));
            }
            if descriptor.initial > max {
                return Err(WasmError::RangeError(format!(
                    "initial table size {} exceeds maximum ({max})",
                    descriptor.initial
                )));
            }
        }
        let null_val = descriptor.element.null_value();
        Ok(Self {
            element: descriptor.element,
            maximum: descriptor.maximum,
            entries: vec![null_val; descriptor.initial as usize],
        })
    }

    /// Element type (`FuncRef` or `ExternRef`).
    pub fn element(&self) -> TableElementType {
        self.element
    }

    /// Current table length.
    pub fn length(&self) -> u32 {
        self.entries.len() as u32
    }

    /// Optional maximum table length.
    pub fn maximum(&self) -> Option<u32> {
        self.maximum
    }

    /// Retrieves the reference at `index`.
    pub fn get(&self, index: u32) -> Result<WasmValue, WasmError> {
        self.entries.get(index as usize).copied().ok_or_else(|| {
            WasmError::RangeError(format!(
                "WebAssembly.Table.get index {index} out of bounds (length {})",
                self.entries.len()
            ))
        })
    }

    /// Stores `value` at `index`, validating bounds and reference type.
    pub fn set(&mut self, index: u32, value: WasmValue) -> Result<(), WasmError> {
        if value.val_type() != self.element.val_type() {
            return Err(WasmError::TypeError(format!(
                "WebAssembly.Table.set expected {:?}, got {:?}",
                self.element.val_type(),
                value.val_type()
            )));
        }
        let len = self.entries.len();
        let slot = self.entries.get_mut(index as usize).ok_or_else(|| {
            WasmError::RangeError(format!(
                "WebAssembly.Table.set index {index} out of bounds (length {len})"
            ))
        })?;
        *slot = value;
        Ok(())
    }

    /// Grows the table by `delta` entries filled with `fill` (or null), returning previous length.
    pub fn grow(&mut self, delta: u32, fill: Option<WasmValue>) -> Result<u32, WasmError> {
        let fill_val = fill.unwrap_or_else(|| self.element.null_value());
        if fill_val.val_type() != self.element.val_type() {
            return Err(WasmError::TypeError(format!(
                "WebAssembly.Table.grow fill value expected {:?}, got {:?}",
                self.element.val_type(),
                fill_val.val_type()
            )));
        }
        let prev = self.length();
        let new_len = prev.checked_add(delta).ok_or_else(|| {
            WasmError::RangeError("WebAssembly.Table.grow length overflow".to_string())
        })?;
        if new_len > MAX_TABLE_ELEMENTS {
            return Err(WasmError::RangeError(format!(
                "WebAssembly.Table.grow({delta}) exceeds MAX_TABLE_ELEMENTS ({MAX_TABLE_ELEMENTS})"
            )));
        }
        if let Some(max) = self.maximum {
            if new_len > max {
                return Err(WasmError::RangeError(format!(
                    "WebAssembly.Table.grow({delta}) exceeds maximum ({max})"
                )));
            }
        }
        self.entries.resize(new_len as usize, fill_val);
        Ok(prev)
    }
}

// ---------------------------------------------------------------------------
// WebAssembly.Global
// ---------------------------------------------------------------------------

/// Descriptor for creating a [`WasmGlobal`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GlobalDescriptor {
    pub val_type: WasmValType,
    pub mutable: bool,
}

/// Typed mutable/immutable WebAssembly global (`WebAssembly.Global`).
#[derive(Clone, Debug, PartialEq)]
pub struct WasmGlobal {
    val_type: WasmValType,
    mutable: bool,
    value: WasmValue,
}

impl WasmGlobal {
    /// Creates a new global enforcing exact initial value type compatibility.
    pub fn new(descriptor: GlobalDescriptor, value: WasmValue) -> Result<Self, WasmError> {
        if value.val_type() != descriptor.val_type {
            return Err(WasmError::TypeError(format!(
                "WebAssembly.Global initial value {:?} does not match {:?}",
                value.val_type(),
                descriptor.val_type
            )));
        }
        Ok(Self {
            val_type: descriptor.val_type,
            mutable: descriptor.mutable,
            value,
        })
    }

    /// Returns the declared [`WasmValType`].
    pub fn val_type(&self) -> WasmValType {
        self.val_type
    }

    /// Returns whether this global is mutable.
    pub fn is_mutable(&self) -> bool {
        self.mutable
    }

    /// Returns the current value.
    pub fn value(&self) -> WasmValue {
        self.value
    }

    /// Updates the global's value; fails with [`WasmError::TypeError`] if immutable or wrong type.
    pub fn set_value(&mut self, value: WasmValue) -> Result<(), WasmError> {
        if !self.mutable {
            return Err(WasmError::TypeError(
                "cannot set value of immutable WebAssembly.Global".to_string(),
            ));
        }
        if value.val_type() != self.val_type {
            return Err(WasmError::TypeError(format!(
                "WebAssembly.Global expected {:?}, got {:?}",
                self.val_type,
                value.val_type()
            )));
        }
        self.value = value;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// ImportObject & Host Callbacks
// ---------------------------------------------------------------------------

/// Host callback invoked when Wasm or JS calls an imported host function.
pub type HostCallback = Rc<dyn Fn(&[WasmValue]) -> Result<Vec<WasmValue>, WasmError>>;

/// Typed host function suitable for `ImportObject`.
#[derive(Clone)]
pub struct HostFunction {
    pub signature: FuncType,
    pub callback: HostCallback,
}

impl HostFunction {
    /// Wraps a closure with an explicit WebAssembly [`FuncType`].
    pub fn new<F>(signature: FuncType, callback: F) -> Self
    where
        F: Fn(&[WasmValue]) -> Result<Vec<WasmValue>, WasmError> + 'static,
    {
        Self {
            signature,
            callback: Rc::new(callback),
        }
    }
}

impl fmt::Debug for HostFunction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HostFunction")
            .field("signature", &self.signature)
            .finish()
    }
}

/// An external WebAssembly value passed in an [`ImportObject`].
#[derive(Clone, Debug)]
pub enum ExternValue {
    Function(HostFunction),
    Memory(Rc<RefCell<WasmMemory>>),
    Table(Rc<RefCell<WasmTable>>),
    Global(Rc<RefCell<WasmGlobal>>),
}

impl ExternValue {
    /// Returns the [`ExternKind`] of this external value.
    pub fn kind(&self) -> ExternKind {
        match self {
            Self::Function(_) => ExternKind::Function,
            Self::Memory(_) => ExternKind::Memory,
            Self::Table(_) => ExternKind::Table,
            Self::Global(_) => ExternKind::Global,
        }
    }
}

/// Two-level namespace (`module -> name -> ExternValue`) passed to `WebAssembly.instantiate`.
#[derive(Clone, Debug, Default)]
pub struct ImportObject {
    modules: BTreeMap<String, BTreeMap<String, ExternValue>>,
}

impl ImportObject {
    /// Creates an empty import object.
    pub fn new() -> Self {
        Self::default()
    }

    /// Inserts an [`ExternValue`] under `(module, name)`.
    pub fn insert(&mut self, module: &str, name: &str, value: ExternValue) {
        self.modules
            .entry(module.to_string())
            .or_default()
            .insert(name.to_string(), value);
    }

    /// Registers a typed host callback under `(module, name)`.
    pub fn add_function<F>(&mut self, module: &str, name: &str, signature: FuncType, callback: F)
    where
        F: Fn(&[WasmValue]) -> Result<Vec<WasmValue>, WasmError> + 'static,
    {
        self.insert(
            module,
            name,
            ExternValue::Function(HostFunction::new(signature, callback)),
        );
    }

    /// Registers a shared handle to a [`WasmMemory`] under `(module, name)`.
    pub fn add_memory(&mut self, module: &str, name: &str, memory: Rc<RefCell<WasmMemory>>) {
        self.insert(module, name, ExternValue::Memory(memory));
    }

    /// Registers a shared handle to a [`WasmTable`] under `(module, name)`.
    pub fn add_table(&mut self, module: &str, name: &str, table: Rc<RefCell<WasmTable>>) {
        self.insert(module, name, ExternValue::Table(table));
    }

    /// Registers a shared handle to a [`WasmGlobal`] under `(module, name)`.
    pub fn add_global(&mut self, module: &str, name: &str, global: Rc<RefCell<WasmGlobal>>) {
        self.insert(module, name, ExternValue::Global(global));
    }

    /// Looks up `(module, name)` in the import object.
    pub fn get(&self, module: &str, name: &str) -> Option<&ExternValue> {
        self.modules.get(module).and_then(|ns| ns.get(name))
    }
}

// ---------------------------------------------------------------------------
// WebAssembly.Instance & Exported Bindings
// ---------------------------------------------------------------------------

/// Internal function table entry inside an instantiated module.
#[derive(Clone)]
enum InstanceFunction {
    Imported(HostFunction),
    Defined {
        signature: FuncType,
        locals: Vec<WasmValType>,
        body: Vec<u8>,
    },
}

impl InstanceFunction {
    fn signature(&self) -> &FuncType {
        match self {
            Self::Imported(hf) => &hf.signature,
            Self::Defined { signature, .. } => signature,
        }
    }
}

/// Exported binding exposed by [`WasmInstance`].
#[derive(Clone, Debug)]
pub enum ExportedValue {
    Function { index: u32, signature: FuncType },
    Memory(Rc<RefCell<WasmMemory>>),
    Table(Rc<RefCell<WasmTable>>),
    Global(Rc<RefCell<WasmGlobal>>),
}

/// Live WebAssembly instance (`WebAssembly.Instance`).
pub struct WasmInstance {
    functions: Vec<InstanceFunction>,
    memories: Vec<Rc<RefCell<WasmMemory>>>,
    globals: Vec<Rc<RefCell<WasmGlobal>>>,
    exports: BTreeMap<String, ExportedValue>,
}

impl WasmInstance {
    /// Instantiates a validated [`WasmModule`] against `imports`, checking every import
    /// descriptor and running active data segments + optional `start` function.
    pub fn new(module: &WasmModule, imports: &ImportObject) -> Result<Self, WasmError> {
        let mut functions = Vec::new();
        let mut memories = Vec::new();
        let mut tables = Vec::new();
        let mut globals = Vec::new();

        // 1. Validate and bind all imports.
        for imp in &module.imports {
            let provided = imports.get(&imp.module, &imp.name).ok_or_else(|| {
                WasmError::LinkError(format!(
                    "missing import '{}.{}' (expected {:?})",
                    imp.module, imp.name, imp.kind
                ))
            })?;

            if provided.kind() != imp.kind {
                return Err(WasmError::LinkError(format!(
                    "import '{}.{}' kind mismatch: expected {:?}, got {:?}",
                    imp.module,
                    imp.name,
                    imp.kind,
                    provided.kind()
                )));
            }

            match (&imp.type_desc, provided) {
                (ImportTypeDesc::Function(expected_sig), ExternValue::Function(hf)) => {
                    if &hf.signature != expected_sig {
                        return Err(WasmError::LinkError(format!(
                            "import function '{}.{}' signature mismatch: expected {:?}, got {:?}",
                            imp.module, imp.name, expected_sig, hf.signature
                        )));
                    }
                    functions.push(InstanceFunction::Imported(hf.clone()));
                }
                (ImportTypeDesc::Memory(expected_mem), ExternValue::Memory(mem_rc)) => {
                    let mem = mem_rc.borrow();
                    if mem.is_shared() != expected_mem.limits.shared {
                        return Err(WasmError::LinkError(format!(
                            "import memory '{}.{}' shared flag mismatch",
                            imp.module, imp.name
                        )));
                    }
                    if mem.pages() < expected_mem.limits.initial {
                        return Err(WasmError::LinkError(format!(
                            "import memory '{}.{}' initial pages {} < required {}",
                            imp.module,
                            imp.name,
                            mem.pages(),
                            expected_mem.limits.initial
                        )));
                    }
                    if let Some(req_max) = expected_mem.limits.maximum {
                        match mem.maximum() {
                            Some(prov_max) if prov_max <= req_max => {}
                            _ => {
                                return Err(WasmError::LinkError(format!(
                                    "import memory '{}.{}' maximum incompatible with required {req_max}",
                                    imp.module, imp.name
                                )));
                            }
                        }
                    }
                    memories.push(Rc::clone(mem_rc));
                }
                (ImportTypeDesc::Table(expected_tab), ExternValue::Table(tab_rc)) => {
                    let tab = tab_rc.borrow();
                    if tab.element() != expected_tab.element {
                        return Err(WasmError::LinkError(format!(
                            "import table '{}.{}' element type mismatch",
                            imp.module, imp.name
                        )));
                    }
                    if tab.length() < expected_tab.limits.initial {
                        return Err(WasmError::LinkError(format!(
                            "import table '{}.{}' initial length {} < required {}",
                            imp.module,
                            imp.name,
                            tab.length(),
                            expected_tab.limits.initial
                        )));
                    }
                    if let Some(req_max) = expected_tab.limits.maximum {
                        match tab.maximum() {
                            Some(prov_max) if prov_max <= req_max => {}
                            _ => {
                                return Err(WasmError::LinkError(format!(
                                    "import table '{}.{}' maximum incompatible with required {req_max}",
                                    imp.module, imp.name
                                )));
                            }
                        }
                    }
                    tables.push(Rc::clone(tab_rc));
                }
                (ImportTypeDesc::Global(expected_glob), ExternValue::Global(glob_rc)) => {
                    let glob = glob_rc.borrow();
                    if glob.val_type() != expected_glob.val_type
                        || glob.is_mutable() != expected_glob.mutable
                    {
                        return Err(WasmError::LinkError(format!(
                            "import global '{}.{}' type/mutability mismatch",
                            imp.module, imp.name
                        )));
                    }
                    globals.push(Rc::clone(glob_rc));
                }
                _ => {
                    return Err(WasmError::LinkError(format!(
                        "import '{}.{}' descriptor mismatch",
                        imp.module, imp.name
                    )));
                }
            }
        }

        // 2. Allocate defined functions, tables, memories, globals.
        for def_fn in &module.defined_functions {
            let signature = module
                .types
                .get(def_fn.type_index as usize)
                .cloned()
                .ok_or_else(|| WasmError::CompileError("invalid function type index".to_string()))?;
            functions.push(InstanceFunction::Defined {
                signature,
                locals: def_fn.locals.clone(),
                body: def_fn.body.clone(),
            });
        }

        for def_tab in &module.defined_tables {
            let tab = WasmTable::new(TableDescriptor {
                element: def_tab.element,
                initial: def_tab.limits.initial,
                maximum: def_tab.limits.maximum,
            })?;
            tables.push(Rc::new(RefCell::new(tab)));
        }

        for def_mem in &module.defined_memories {
            let mem = WasmMemory::new(MemoryDescriptor {
                initial: def_mem.limits.initial,
                maximum: def_mem.limits.maximum,
                shared: def_mem.limits.shared,
            })?;
            memories.push(Rc::new(RefCell::new(mem)));
        }

        for def_glob in &module.defined_globals {
            let init_val = eval_init_expr(def_glob.init, &globals)?;
            let glob = WasmGlobal::new(
                GlobalDescriptor {
                    val_type: def_glob.ty.val_type,
                    mutable: def_glob.ty.mutable,
                },
                init_val,
            )?;
            globals.push(Rc::new(RefCell::new(glob)));
        }

        // 3. Apply active data segments.
        for seg in &module.data_segments {
            let offset_val = eval_init_expr(seg.offset, &globals)?;
            let offset = match offset_val {
                WasmValue::I32(v) if v >= 0 => v as usize,
                _ => {
                    return Err(WasmError::RuntimeError(
                        "active data segment offset must evaluate to non-negative i32".to_string(),
                    ));
                }
            };
            let mem_rc = memories.get(seg.memory_index as usize).ok_or_else(|| {
                WasmError::RuntimeError(format!(
                    "data segment references missing memory {}",
                    seg.memory_index
                ))
            })?;
            mem_rc.borrow_mut().write_bytes(offset, &seg.bytes)?;
        }

        // 4. Populate export map.
        let mut exports = BTreeMap::new();
        for exp in &module.exports {
            let val = match exp.kind {
                ExternKind::Function => ExportedValue::Function {
                    index: exp.index,
                    signature: module.func_type_for_index(exp.index)?.clone(),
                },
                ExternKind::Memory => ExportedValue::Memory(Rc::clone(&memories[exp.index as usize])),
                ExternKind::Table => ExportedValue::Table(Rc::clone(&tables[exp.index as usize])),
                ExternKind::Global => ExportedValue::Global(Rc::clone(&globals[exp.index as usize])),
            };
            exports.insert(exp.name.clone(), val);
        }

        let mut instance = Self {
            functions,
            memories,
            globals,
            exports,
        };

        // 5. Execute start function if declared.
        if let Some(start_idx) = module.start_function {
            instance.call_func_index(start_idx, &[])?;
        }

        Ok(instance)
    }

    /// Lists all export names bound on this instance.
    pub fn export_names(&self) -> Vec<&str> {
        self.exports.keys().map(String::as_str).collect()
    }

    /// Returns an exported binding by name.
    pub fn get_export(&self, name: &str) -> Option<&ExportedValue> {
        self.exports.get(name)
    }

    /// Returns an exported [`WasmMemory`] handle by name.
    pub fn exported_memory(&self, name: &str) -> Option<Rc<RefCell<WasmMemory>>> {
        match self.exports.get(name) {
            Some(ExportedValue::Memory(m)) => Some(Rc::clone(m)),
            _ => None,
        }
    }

    /// Returns an exported [`WasmTable`] handle by name.
    pub fn exported_table(&self, name: &str) -> Option<Rc<RefCell<WasmTable>>> {
        match self.exports.get(name) {
            Some(ExportedValue::Table(t)) => Some(Rc::clone(t)),
            _ => None,
        }
    }

    /// Returns an exported [`WasmGlobal`] handle by name.
    pub fn exported_global(&self, name: &str) -> Option<Rc<RefCell<WasmGlobal>>> {
        match self.exports.get(name) {
            Some(ExportedValue::Global(g)) => Some(Rc::clone(g)),
            _ => None,
        }
    }

    /// Invokes an exported function by name with typed arguments.
    pub fn call_export(
        &mut self,
        name: &str,
        args: &[WasmValue],
    ) -> Result<Vec<WasmValue>, WasmError> {
        let func_idx = match self.exports.get(name) {
            Some(ExportedValue::Function { index, .. }) => *index,
            Some(_) => {
                return Err(WasmError::TypeError(format!(
                    "export '{name}' is not a function"
                )));
            }
            None => {
                return Err(WasmError::RuntimeError(format!(
                    "export '{name}' does not exist"
                )));
            }
        };
        self.call_func_index(func_idx, args)
    }

    fn call_func_index(
        &mut self,
        func_idx: u32,
        args: &[WasmValue],
    ) -> Result<Vec<WasmValue>, WasmError> {
        let func = self
            .functions
            .get(func_idx as usize)
            .cloned()
            .ok_or_else(|| {
                WasmError::RuntimeError(format!("function index {func_idx} out of bounds"))
            })?;

        let sig = func.signature().clone();
        if args.len() != sig.params.len() {
            return Err(WasmError::TypeError(format!(
                "expected {} arguments, got {}",
                sig.params.len(),
                args.len()
            )));
        }
        for (i, (arg, expected)) in args.iter().zip(sig.params.iter()).enumerate() {
            if arg.val_type() != *expected {
                return Err(WasmError::TypeError(format!(
                    "argument {i} type mismatch: expected {:?}, got {:?}",
                    expected,
                    arg.val_type()
                )));
            }
        }

        let results = match func {
            InstanceFunction::Imported(hf) => (hf.callback)(args)?,
            InstanceFunction::Defined {
                signature,
                locals,
                body,
            } => self.exec_defined(&signature, &locals, &body, args)?,
        };

        if results.len() != sig.results.len() {
            return Err(WasmError::RuntimeError(format!(
                "function returned {} values, expected {}",
                results.len(),
                sig.results.len()
            )));
        }
        for (res, expected) in results.iter().zip(sig.results.iter()) {
            if res.val_type() != *expected {
                return Err(WasmError::RuntimeError(format!(
                    "function return type mismatch: expected {:?}, got {:?}",
                    expected,
                    res.val_type()
                )));
            }
        }
        Ok(results)
    }

    fn exec_defined(
        &mut self,
        sig: &FuncType,
        declared_locals: &[WasmValType],
        body: &[u8],
        args: &[WasmValue],
    ) -> Result<Vec<WasmValue>, WasmError> {
        let mut locals = Vec::with_capacity(args.len() + declared_locals.len());
        locals.extend_from_slice(args);
        for &ty in declared_locals {
            locals.push(WasmValue::default_for(ty));
        }

        let mut stack: Vec<WasmValue> = Vec::new();
        let mut reader = BinaryReader::new(body);

        while !reader.is_eof() {
            let op = reader.read_byte()?;
            match op {
                0x00 => {
                    return Err(WasmError::RuntimeError("wasm trap: unreachable".to_string()));
                }
                0x01 => {} // nop
                0x0B | 0x0F => break, // end / return
                0x10 => {
                    // call funcidx
                    let callee = reader.read_u32_leb128()?;
                    let callee_sig = self
                        .functions
                        .get(callee as usize)
                        .ok_or_else(|| {
                            WasmError::RuntimeError(format!("call to invalid function {callee}"))
                        })?
                        .signature()
                        .clone();
                    let n_params = callee_sig.params.len();
                    if stack.len() < n_params {
                        return Err(WasmError::RuntimeError(
                            "operand stack underflow on call".to_string(),
                        ));
                    }
                    let split_at = stack.len() - n_params;
                    let call_args: Vec<WasmValue> = stack.drain(split_at..).collect();
                    let ret = self.call_func_index(callee, &call_args)?;
                    stack.extend(ret);
                }
                0x1A => {
                    // drop
                    stack.pop().ok_or_else(|| {
                        WasmError::RuntimeError("operand stack underflow on drop".to_string())
                    })?;
                }
                0x20 => {
                    // local.get
                    let idx = reader.read_u32_leb128()? as usize;
                    let v = *locals.get(idx).ok_or_else(|| {
                        WasmError::RuntimeError(format!("local.get index {idx} out of bounds"))
                    })?;
                    stack.push(v);
                }
                0x21 => {
                    // local.set
                    let idx = reader.read_u32_leb128()? as usize;
                    let v = stack.pop().ok_or_else(|| {
                        WasmError::RuntimeError("operand stack underflow on local.set".to_string())
                    })?;
                    let slot = locals.get_mut(idx).ok_or_else(|| {
                        WasmError::RuntimeError(format!("local.set index {idx} out of bounds"))
                    })?;
                    *slot = v;
                }
                0x22 => {
                    // local.tee
                    let idx = reader.read_u32_leb128()? as usize;
                    let v = *stack.last().ok_or_else(|| {
                        WasmError::RuntimeError("operand stack underflow on local.tee".to_string())
                    })?;
                    let slot = locals.get_mut(idx).ok_or_else(|| {
                        WasmError::RuntimeError(format!("local.tee index {idx} out of bounds"))
                    })?;
                    *slot = v;
                }
                0x23 => {
                    // global.get
                    let idx = reader.read_u32_leb128()? as usize;
                    let g = self.globals.get(idx).ok_or_else(|| {
                        WasmError::RuntimeError(format!("global.get index {idx} out of bounds"))
                    })?;
                    stack.push(g.borrow().value());
                }
                0x24 => {
                    // global.set
                    let idx = reader.read_u32_leb128()? as usize;
                    let v = stack.pop().ok_or_else(|| {
                        WasmError::RuntimeError("operand stack underflow on global.set".to_string())
                    })?;
                    let g = self.globals.get(idx).ok_or_else(|| {
                        WasmError::RuntimeError(format!("global.set index {idx} out of bounds"))
                    })?;
                    g.borrow_mut().set_value(v)?;
                }
                0x28 => {
                    // i32.load
                    let _align = reader.read_u32_leb128()?;
                    let offset = reader.read_u32_leb128()? as usize;
                    let base = pop_i32(&mut stack)? as u32 as usize;
                    let addr = base.checked_add(offset).ok_or_else(|| {
                        WasmError::RuntimeError("i32.load address overflow".to_string())
                    })?;
                    let mem = self.memories.first().ok_or_else(|| {
                        WasmError::RuntimeError("i32.load without linear memory".to_string())
                    })?;
                    let val = mem.borrow().read_u32_le(addr)? as i32;
                    stack.push(WasmValue::I32(val));
                }
                0x36 => {
                    // i32.store
                    let _align = reader.read_u32_leb128()?;
                    let offset = reader.read_u32_leb128()? as usize;
                    let val = pop_i32(&mut stack)? as u32;
                    let base = pop_i32(&mut stack)? as u32 as usize;
                    let addr = base.checked_add(offset).ok_or_else(|| {
                        WasmError::RuntimeError("i32.store address overflow".to_string())
                    })?;
                    let mem = self.memories.first().ok_or_else(|| {
                        WasmError::RuntimeError("i32.store without linear memory".to_string())
                    })?;
                    mem.borrow_mut().write_u32_le(addr, val)?;
                }
                0x41 => stack.push(WasmValue::I32(reader.read_i32_leb128()?)),
                0x42 => stack.push(WasmValue::I64(reader.read_i64_leb128()?)),
                0x43 => stack.push(WasmValue::F32(reader.read_f32_le()?)),
                0x44 => stack.push(WasmValue::F64(reader.read_f64_le()?)),
                0x6A => {
                    let b = pop_i32(&mut stack)?;
                    let a = pop_i32(&mut stack)?;
                    stack.push(WasmValue::I32(a.wrapping_add(b)));
                }
                0x6B => {
                    let b = pop_i32(&mut stack)?;
                    let a = pop_i32(&mut stack)?;
                    stack.push(WasmValue::I32(a.wrapping_sub(b)));
                }
                0x6C => {
                    let b = pop_i32(&mut stack)?;
                    let a = pop_i32(&mut stack)?;
                    stack.push(WasmValue::I32(a.wrapping_mul(b)));
                }
                0x6D => {
                    let b = pop_i32(&mut stack)?;
                    let a = pop_i32(&mut stack)?;
                    if b == 0 {
                        return Err(WasmError::RuntimeError(
                            "wasm trap: integer divide by zero".to_string(),
                        ));
                    }
                    if a == i32::MIN && b == -1 {
                        return Err(WasmError::RuntimeError(
                            "wasm trap: integer overflow".to_string(),
                        ));
                    }
                    stack.push(WasmValue::I32(a / b));
                }
                0x71 => {
                    let b = pop_i32(&mut stack)?;
                    let a = pop_i32(&mut stack)?;
                    stack.push(WasmValue::I32(a & b));
                }
                0x72 => {
                    let b = pop_i32(&mut stack)?;
                    let a = pop_i32(&mut stack)?;
                    stack.push(WasmValue::I32(a | b));
                }
                0x73 => {
                    let b = pop_i32(&mut stack)?;
                    let a = pop_i32(&mut stack)?;
                    stack.push(WasmValue::I32(a ^ b));
                }
                0x7C => {
                    let b = pop_i64(&mut stack)?;
                    let a = pop_i64(&mut stack)?;
                    stack.push(WasmValue::I64(a.wrapping_add(b)));
                }
                0x7D => {
                    let b = pop_i64(&mut stack)?;
                    let a = pop_i64(&mut stack)?;
                    stack.push(WasmValue::I64(a.wrapping_sub(b)));
                }
                0x7E => {
                    let b = pop_i64(&mut stack)?;
                    let a = pop_i64(&mut stack)?;
                    stack.push(WasmValue::I64(a.wrapping_mul(b)));
                }
                other => {
                    return Err(WasmError::RuntimeError(format!(
                        "unsupported wasm opcode 0x{other:02X}"
                    )));
                }
            }
        }

        let n_res = sig.results.len();
        if stack.len() < n_res {
            return Err(WasmError::RuntimeError(
                "function exited with insufficient values on stack".to_string(),
            ));
        }
        let split_at = stack.len() - n_res;
        Ok(stack.drain(split_at..).collect())
    }
}

fn eval_init_expr(
    expr: InitExpr,
    globals: &[Rc<RefCell<WasmGlobal>>],
) -> Result<WasmValue, WasmError> {
    match expr {
        InitExpr::Const(v) => Ok(v),
        InitExpr::GlobalGet(idx) => globals
            .get(idx as usize)
            .map(|g| g.borrow().value())
            .ok_or_else(|| {
                WasmError::CompileError(format!(
                    "init expression global.get references out-of-bounds index {idx}"
                ))
            }),
    }
}

fn pop_i32(stack: &mut Vec<WasmValue>) -> Result<i32, WasmError> {
    match stack.pop() {
        Some(WasmValue::I32(v)) => Ok(v),
        Some(other) => Err(WasmError::RuntimeError(format!(
            "expected i32 on operand stack, got {:?}",
            other.val_type()
        ))),
        None => Err(WasmError::RuntimeError(
            "operand stack underflow expecting i32".to_string(),
        )),
    }
}

fn pop_i64(stack: &mut Vec<WasmValue>) -> Result<i64, WasmError> {
    match stack.pop() {
        Some(WasmValue::I64(v)) => Ok(v),
        Some(other) => Err(WasmError::RuntimeError(format!(
            "expected i64 on operand stack, got {:?}",
            other.val_type()
        ))),
        None => Err(WasmError::RuntimeError(
            "operand stack underflow expecting i64".to_string(),
        )),
    }
}

// ---------------------------------------------------------------------------
// WebAssembly Namespace Entry Points
// ---------------------------------------------------------------------------

/// Result of `WebAssembly.instantiate(bytes, imports)` and `instantiate_streaming(...)`.
pub struct InstantiatedSource {
    pub module: WasmModule,
    pub instance: WasmInstance,
}

/// Top-level `WebAssembly` JavaScript namespace facade.
pub struct WebAssembly;

impl WebAssembly {
    /// `WebAssembly.validate(bytes)`: returns `true` iff `bytes` is a valid `.wasm` module.
    pub fn validate(bytes: &[u8]) -> bool {
        WasmModule::compile(bytes).is_ok()
    }

    /// `WebAssembly.compile(bytes)`: validates and compiles `bytes` into a [`WasmModule`].
    pub fn compile(bytes: &[u8]) -> Result<WasmModule, WasmError> {
        WasmModule::compile(bytes)
    }

    /// `WebAssembly.Module.exports(module)`.
    pub fn module_exports(module: &WasmModule) -> &[ExportDescriptor] {
        module.exports()
    }

    /// `WebAssembly.Module.imports(module)`.
    pub fn module_imports(module: &WasmModule) -> &[ImportDescriptor] {
        module.imports()
    }

    /// `WebAssembly.instantiate(bytes, importObject)`.
    pub fn instantiate(
        bytes: &[u8],
        imports: &ImportObject,
    ) -> Result<InstantiatedSource, WasmError> {
        let module = Self::compile(bytes)?;
        let instance = WasmInstance::new(&module, imports)?;
        Ok(InstantiatedSource { module, instance })
    }

    /// `WebAssembly.instantiate(module, importObject)`.
    pub fn instantiate_module(
        module: &WasmModule,
        imports: &ImportObject,
    ) -> Result<WasmInstance, WasmError> {
        WasmInstance::new(module, imports)
    }

    /// `WebAssembly.instantiateStreaming(response, importObject)`:
    /// validates the `application/wasm` MIME type per the W3C WebAssembly Web API spec,
    /// assembles streamed chunks, compiles, and instantiates.
    pub fn instantiate_streaming(
        mime_type: &str,
        chunks: &[&[u8]],
        imports: &ImportObject,
    ) -> Result<InstantiatedSource, WasmError> {
        let essence = mime_type
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if essence != "application/wasm" {
            return Err(WasmError::TypeError(format!(
                "WebAssembly.instantiateStreaming requires MIME type 'application/wasm', got '{mime_type}'"
            )));
        }
        let total_len: usize = chunks.iter().map(|c| c.len()).sum();
        let mut assembled = Vec::with_capacity(total_len);
        for chunk in chunks {
            assembled.extend_from_slice(chunk);
        }
        Self::instantiate(&assembled, imports)
    }
}

// ---------------------------------------------------------------------------
// SharedArrayBuffer & Cross-Origin Isolation Gate (COOP/COEP)
// ---------------------------------------------------------------------------

/// Browser cross-origin isolation policy controlling `SharedArrayBuffer` availability.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CrossOriginIsolationPolicy {
    pub cross_origin_isolated: bool,
}

impl CrossOriginIsolationPolicy {
    /// Creates an explicit isolation policy.
    pub const fn new(cross_origin_isolated: bool) -> Self {
        Self {
            cross_origin_isolated,
        }
    }

    /// Derives `crossOriginIsolated` from HTTP `Cross-Origin-Opener-Policy` and
    /// `Cross-Origin-Embedder-Policy` response headers.
    pub fn from_headers(coop: Option<&str>, coep: Option<&str>) -> Self {
        let coop_ok = coop
            .map(|v| v.trim().eq_ignore_ascii_case("same-origin"))
            .unwrap_or(false);
        let coep_ok = coep
            .map(|v| {
                let t = v.trim();
                t.eq_ignore_ascii_case("require-corp") || t.eq_ignore_ascii_case("credentialless")
            })
            .unwrap_or(false);
        Self {
            cross_origin_isolated: coop_ok && coep_ok,
        }
    }

    /// Returns whether `self.crossOriginIsolated` is `true`.
    pub const fn is_cross_origin_isolated(&self) -> bool {
        self.cross_origin_isolated
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WaiterStatus {
    Waiting,
    Notified,
}

#[derive(Debug)]
struct SharedBufferInner {
    bytes: Vec<u8>,
    next_waiter_id: u64,
    wait_queues: BTreeMap<usize, VecDeque<u64>>,
    waiter_states: BTreeMap<u64, WaiterStatus>,
}

/// ES2022 `SharedArrayBuffer` gated by [`CrossOriginIsolationPolicy`].
///
/// Cloning a `SharedArrayBuffer` produces another handle to the exact same backing store
/// and `Atomics` waiter list (modeling structured clone / postMessage transfer across workers).
#[derive(Clone, Debug)]
pub struct SharedArrayBuffer {
    inner: Rc<RefCell<SharedBufferInner>>,
}

impl SharedArrayBuffer {
    /// Constructs a zero-initialized `SharedArrayBuffer` if `policy.cross_origin_isolated` is `true`.
    pub fn new(
        byte_length: usize,
        policy: CrossOriginIsolationPolicy,
    ) -> Result<Self, WasmError> {
        if !policy.is_cross_origin_isolated() {
            return Err(WasmError::SecurityError(
                "SharedArrayBuffer requires crossOriginIsolated (COOP: same-origin + COEP: require-corp/credentialless)".to_string(),
            ));
        }
        if byte_length > MAX_SAB_BYTE_LENGTH {
            return Err(WasmError::RangeError(format!(
                "SharedArrayBuffer byte_length {byte_length} exceeds MAX_SAB_BYTE_LENGTH ({MAX_SAB_BYTE_LENGTH})"
            )));
        }
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(byte_length).map_err(|_| {
            WasmError::RangeError("unable to allocate SharedArrayBuffer".to_string())
        })?;
        bytes.resize(byte_length, 0);

        Ok(Self {
            inner: Rc::new(RefCell::new(SharedBufferInner {
                bytes,
                next_waiter_id: 1,
                wait_queues: BTreeMap::new(),
                waiter_states: BTreeMap::new(),
            })),
        })
    }

    /// Returns the buffer length in bytes (`SharedArrayBuffer.prototype.byteLength`).
    pub fn byte_length(&self) -> usize {
        self.inner.borrow().bytes.len()
    }

    /// Returns a copy of bytes in `offset..offset + len`.
    pub fn read_bytes(&self, offset: usize, len: usize) -> Result<Vec<u8>, WasmError> {
        let inner = self.inner.borrow();
        let end = offset.checked_add(len).ok_or_else(|| {
            WasmError::RangeError("SharedArrayBuffer read offset overflow".to_string())
        })?;
        if end > inner.bytes.len() {
            return Err(WasmError::RangeError(format!(
                "SharedArrayBuffer read {offset}..{end} out of bounds (len {})",
                inner.bytes.len()
            )));
        }
        Ok(inner.bytes[offset..end].to_vec())
    }

    /// Copies `src` into the buffer starting at `offset`.
    pub fn write_bytes(&self, offset: usize, src: &[u8]) -> Result<(), WasmError> {
        let mut inner = self.inner.borrow_mut();
        let end = offset.checked_add(src.len()).ok_or_else(|| {
            WasmError::RangeError("SharedArrayBuffer write offset overflow".to_string())
        })?;
        if end > inner.bytes.len() {
            return Err(WasmError::RangeError(format!(
                "SharedArrayBuffer write {offset}..{end} out of bounds (len {})",
                inner.bytes.len()
            )));
        }
        inner.bytes[offset..end].copy_from_slice(src);
        Ok(())
    }

    /// Creates a new `SharedArrayBuffer` copied from `begin..end` (also COOP/COEP gated).
    pub fn slice(
        &self,
        begin: usize,
        end: usize,
        policy: CrossOriginIsolationPolicy,
    ) -> Result<Self, WasmError> {
        let len = self.byte_length();
        let clamped_begin = begin.min(len);
        let clamped_end = end.min(len);
        let slice_len = clamped_end.saturating_sub(clamped_begin);
        let copy = Self::new(slice_len, policy)?;
        if slice_len > 0 {
            let data = self.read_bytes(clamped_begin, slice_len)?;
            copy.write_bytes(0, &data)?;
        }
        Ok(copy)
    }
}

// ---------------------------------------------------------------------------
// Atomics (ES2022 §25.4)
// ---------------------------------------------------------------------------

/// Result of `Atomics.wait`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaitResult {
    /// Woken by `Atomics.notify`.
    Ok,
    /// Value at index did not equal `expected`.
    NotEqual,
    /// Wait timed out before notification.
    TimedOut,
}

/// Handle returned by [`Atomics::wait_enqueue`] for cooperative waiter-queue scheduling.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaitTicket {
    /// Value did not match `expected`; caller was not enqueued.
    NotEqual,
    /// Caller was enqueued on the waiter list with this unique waiter ID.
    Waiting(u64),
}

/// ECMAScript `Atomics` operations over `Int32Array` indices on a [`SharedArrayBuffer`].
pub struct Atomics;

impl Atomics {
    /// `Atomics.isLockFree(size)`: returns `true` for 1-, 2-, 4-, and 8-byte integer elements.
    pub const fn is_lock_free(byte_size: usize) -> bool {
        matches!(byte_size, 1 | 2 | 4 | 8)
    }

    fn i32_offset(inner: &SharedBufferInner, index: usize) -> Result<usize, WasmError> {
        let byte_offset = index.checked_mul(4).ok_or_else(|| {
            WasmError::RangeError("Atomics index overflow".to_string())
        })?;
        let end = byte_offset.checked_add(4).ok_or_else(|| {
            WasmError::RangeError("Atomics byte offset overflow".to_string())
        })?;
        if end > inner.bytes.len() {
            return Err(WasmError::RangeError(format!(
                "Atomics i32 index {index} (bytes {byte_offset}..{end}) out of bounds (len {})",
                inner.bytes.len()
            )));
        }
        Ok(byte_offset)
    }

    fn read_i32_at(inner: &SharedBufferInner, byte_offset: usize) -> i32 {
        i32::from_le_bytes([
            inner.bytes[byte_offset],
            inner.bytes[byte_offset + 1],
            inner.bytes[byte_offset + 2],
            inner.bytes[byte_offset + 3],
        ])
    }

    fn write_i32_at(inner: &mut SharedBufferInner, byte_offset: usize, value: i32) {
        inner.bytes[byte_offset..byte_offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    /// `Atomics.load(typedArray, index)`.
    pub fn load(sab: &SharedArrayBuffer, index: usize) -> Result<i32, WasmError> {
        let inner = sab.inner.borrow();
        let off = Self::i32_offset(&inner, index)?;
        Ok(Self::read_i32_at(&inner, off))
    }

    /// `Atomics.store(typedArray, index, value)` — returns `value`.
    pub fn store(sab: &SharedArrayBuffer, index: usize, value: i32) -> Result<i32, WasmError> {
        let mut inner = sab.inner.borrow_mut();
        let off = Self::i32_offset(&inner, index)?;
        Self::write_i32_at(&mut inner, off, value);
        Ok(value)
    }

    /// `Atomics.add(typedArray, index, value)` — returns the previous value.
    pub fn add(sab: &SharedArrayBuffer, index: usize, value: i32) -> Result<i32, WasmError> {
        let mut inner = sab.inner.borrow_mut();
        let off = Self::i32_offset(&inner, index)?;
        let old = Self::read_i32_at(&inner, off);
        Self::write_i32_at(&mut inner, off, old.wrapping_add(value));
        Ok(old)
    }

    /// `Atomics.sub(typedArray, index, value)` — returns the previous value.
    pub fn sub(sab: &SharedArrayBuffer, index: usize, value: i32) -> Result<i32, WasmError> {
        let mut inner = sab.inner.borrow_mut();
        let off = Self::i32_offset(&inner, index)?;
        let old = Self::read_i32_at(&inner, off);
        Self::write_i32_at(&mut inner, off, old.wrapping_sub(value));
        Ok(old)
    }

    /// `Atomics.and(typedArray, index, value)` — returns the previous value.
    pub fn and(sab: &SharedArrayBuffer, index: usize, value: i32) -> Result<i32, WasmError> {
        let mut inner = sab.inner.borrow_mut();
        let off = Self::i32_offset(&inner, index)?;
        let old = Self::read_i32_at(&inner, off);
        Self::write_i32_at(&mut inner, off, old & value);
        Ok(old)
    }

    /// `Atomics.or(typedArray, index, value)` — returns the previous value.
    pub fn or(sab: &SharedArrayBuffer, index: usize, value: i32) -> Result<i32, WasmError> {
        let mut inner = sab.inner.borrow_mut();
        let off = Self::i32_offset(&inner, index)?;
        let old = Self::read_i32_at(&inner, off);
        Self::write_i32_at(&mut inner, off, old | value);
        Ok(old)
    }

    /// `Atomics.xor(typedArray, index, value)` — returns the previous value.
    pub fn xor(sab: &SharedArrayBuffer, index: usize, value: i32) -> Result<i32, WasmError> {
        let mut inner = sab.inner.borrow_mut();
        let off = Self::i32_offset(&inner, index)?;
        let old = Self::read_i32_at(&inner, off);
        Self::write_i32_at(&mut inner, off, old ^ value);
        Ok(old)
    }

    /// `Atomics.exchange(typedArray, index, value)` — returns the previous value.
    pub fn exchange(sab: &SharedArrayBuffer, index: usize, value: i32) -> Result<i32, WasmError> {
        let mut inner = sab.inner.borrow_mut();
        let off = Self::i32_offset(&inner, index)?;
        let old = Self::read_i32_at(&inner, off);
        Self::write_i32_at(&mut inner, off, value);
        Ok(old)
    }

    /// `Atomics.compareExchange(typedArray, index, expectedValue, replacementValue)` —
    /// stores `replacement` iff current equals `expected`; always returns the previous value.
    pub fn compare_exchange(
        sab: &SharedArrayBuffer,
        index: usize,
        expected: i32,
        replacement: i32,
    ) -> Result<i32, WasmError> {
        let mut inner = sab.inner.borrow_mut();
        let off = Self::i32_offset(&inner, index)?;
        let old = Self::read_i32_at(&inner, off);
        if old == expected {
            Self::write_i32_at(&mut inner, off, replacement);
        }
        Ok(old)
    }

    /// Enqueues a cooperative waiter on `index`'s FIFO waiter list if `load(index) == expected`.
    pub fn wait_enqueue(
        sab: &SharedArrayBuffer,
        index: usize,
        expected: i32,
    ) -> Result<WaitTicket, WasmError> {
        let mut inner = sab.inner.borrow_mut();
        let off = Self::i32_offset(&inner, index)?;
        let current = Self::read_i32_at(&inner, off);
        if current != expected {
            return Ok(WaitTicket::NotEqual);
        }
        let id = inner.next_waiter_id;
        inner.next_waiter_id += 1;
        inner.wait_queues.entry(off).or_default().push_back(id);
        inner.waiter_states.insert(id, WaiterStatus::Waiting);
        Ok(WaitTicket::Waiting(id))
    }

    /// Polls a previously enqueued waiter, applying an optional timeout against `elapsed_ms`.
    pub fn poll_wait(
        sab: &SharedArrayBuffer,
        index: usize,
        waiter_id: u64,
        elapsed_ms: u64,
        timeout_ms: Option<u64>,
    ) -> Result<Option<WaitResult>, WasmError> {
        let mut inner = sab.inner.borrow_mut();
        let off = Self::i32_offset(&inner, index)?;
        match inner.waiter_states.get(&waiter_id).copied() {
            Some(WaiterStatus::Notified) => {
                inner.waiter_states.remove(&waiter_id);
                Ok(Some(WaitResult::Ok))
            }
            Some(WaiterStatus::Waiting) => {
                if timeout_ms.is_some_and(|limit| elapsed_ms >= limit) {
                    if let Some(q) = inner.wait_queues.get_mut(&off) {
                        q.retain(|&id| id != waiter_id);
                    }
                    inner.waiter_states.remove(&waiter_id);
                    Ok(Some(WaitResult::TimedOut))
                } else {
                    Ok(None)
                }
            }
            None => Ok(Some(WaitResult::TimedOut)),
        }
    }

    /// Synchronous `Atomics.wait(typedArray, index, value, timeout)`:
    /// returns `NotEqual` immediately if the current value differs from `expected`,
    /// or `TimedOut` if no notifier wakes the wait within `timeout_ms`.
    pub fn wait(
        sab: &SharedArrayBuffer,
        index: usize,
        expected: i32,
        timeout_ms: Option<u64>,
    ) -> Result<WaitResult, WasmError> {
        match Self::wait_enqueue(sab, index, expected)? {
            WaitTicket::NotEqual => Ok(WaitResult::NotEqual),
            WaitTicket::Waiting(id) => {
                // In single-threaded synchronous wait without another active thread,
                // any finite timeout expires and cleans up the waiter entry.
                let elapsed = timeout_ms.unwrap_or(0);
                let _ = Self::poll_wait(sab, index, id, elapsed, Some(elapsed))?;
                Ok(WaitResult::TimedOut)
            }
        }
    }

    /// `Atomics.notify(typedArray, index, count)`: wakes up to `count` (or all if `None`)
    /// queued waiters on `index` in FIFO order, returning the number of woken waiters.
    pub fn notify(
        sab: &SharedArrayBuffer,
        index: usize,
        count: Option<usize>,
    ) -> Result<usize, WasmError> {
        let mut inner = sab.inner.borrow_mut();
        let off = Self::i32_offset(&inner, index)?;
        let limit = count.unwrap_or(usize::MAX);
        let mut woken_ids = Vec::new();
        if let Some(queue) = inner.wait_queues.get_mut(&off) {
            while woken_ids.len() < limit {
                if let Some(waiter_id) = queue.pop_front() {
                    woken_ids.push(waiter_id);
                } else {
                    break;
                }
            }
        }
        let woken = woken_ids.len();
        for waiter_id in woken_ids {
            inner.waiter_states.insert(waiter_id, WaiterStatus::Notified);
        }
        Ok(woken)
    }

    /// Returns the number of currently sleeping waiters at `index`.
    pub fn waiter_count(sab: &SharedArrayBuffer, index: usize) -> Result<usize, WasmError> {
        let inner = sab.inner.borrow();
        let off = Self::i32_offset(&inner, index)?;
        Ok(inner.wait_queues.get(&off).map_or(0, VecDeque::len))
    }
}

// ---------------------------------------------------------------------------
// Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    // -- Helpers for building spec-compliant minimal .wasm binaries --

    fn push_leb_u32(out: &mut Vec<u8>, mut v: u32) {
        loop {
            let mut b = (v & 0x7F) as u8;
            v >>= 7;
            if v != 0 {
                b |= 0x80;
            }
            out.push(b);
            if v == 0 {
                break;
            }
        }
    }

    fn push_name(out: &mut Vec<u8>, s: &str) {
        push_leb_u32(out, s.len() as u32);
        out.extend_from_slice(s.as_bytes());
    }

    fn push_section(wasm: &mut Vec<u8>, id: u8, payload: &[u8]) {
        wasm.push(id);
        push_leb_u32(wasm, payload.len() as u32);
        wasm.extend_from_slice(payload);
    }

    fn empty_wasm_header() -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(&WASM_MAGIC);
        b.extend_from_slice(&WASM_VERSION.to_le_bytes());
        b
    }

    /// Builds a valid `.wasm` module with:
    /// - Type 0: `(i32, i32) -> i32`
    /// - Import 0: `env.host_mul : (i32, i32) -> i32`
    /// - Func 1 (defined): `add(a, b) = a + b`
    /// - Func 2 (defined): `mul_plus_one(a, b) = host_mul(a, b) + 1`
    /// - Memory 0: initial 1, max 4
    /// - Global 0: mutable i32 = 42
    /// - Exports: `add` (func 1), `mul_plus_one` (func 2), `mem` (memory 0), `counter` (global 0)
    /// - Active Data segment: writes `b"WASM"` at offset 16 in memory 0
    fn build_rich_sample_wasm() -> Vec<u8> {
        let mut wasm = empty_wasm_header();

        // Type section (1): 1 functype (i32, i32) -> i32
        let mut type_sec = Vec::new();
        push_leb_u32(&mut type_sec, 1);
        type_sec.push(0x60);
        push_leb_u32(&mut type_sec, 2);
        type_sec.extend_from_slice(&[0x7F, 0x7F]);
        push_leb_u32(&mut type_sec, 1);
        type_sec.push(0x7F);
        push_section(&mut wasm, 1, &type_sec);

        // Import section (2): env.host_mul (func type 0)
        let mut import_sec = Vec::new();
        push_leb_u32(&mut import_sec, 1);
        push_name(&mut import_sec, "env");
        push_name(&mut import_sec, "host_mul");
        import_sec.push(0x00); // func
        push_leb_u32(&mut import_sec, 0); // typeidx 0
        push_section(&mut wasm, 2, &import_sec);

        // Function section (3): 2 defined functions both type 0
        let mut func_sec = Vec::new();
        push_leb_u32(&mut func_sec, 2);
        push_leb_u32(&mut func_sec, 0);
        push_leb_u32(&mut func_sec, 0);
        push_section(&mut wasm, 3, &func_sec);

        // Memory section (5): 1 memory, initial=1, max=4
        let mut mem_sec = Vec::new();
        push_leb_u32(&mut mem_sec, 1);
        mem_sec.push(0x01); // has_max
        push_leb_u32(&mut mem_sec, 1);
        push_leb_u32(&mut mem_sec, 4);
        push_section(&mut wasm, 5, &mem_sec);

        // Global section (6): 1 mutable i32 = 42
        let mut glob_sec = Vec::new();
        push_leb_u32(&mut glob_sec, 1);
        glob_sec.push(0x7F); // i32
        glob_sec.push(0x01); // mutable
        glob_sec.push(0x41); // i32.const
        glob_sec.push(42);   // 42 in signed LEB128
        glob_sec.push(0x0B); // end
        push_section(&mut wasm, 6, &glob_sec);

        // Export section (7)
        let mut exp_sec = Vec::new();
        push_leb_u32(&mut exp_sec, 4);
        push_name(&mut exp_sec, "add");
        exp_sec.push(0x00);
        push_leb_u32(&mut exp_sec, 1); // func 1
        push_name(&mut exp_sec, "mul_plus_one");
        exp_sec.push(0x00);
        push_leb_u32(&mut exp_sec, 2); // func 2
        push_name(&mut exp_sec, "mem");
        exp_sec.push(0x02);
        push_leb_u32(&mut exp_sec, 0); // memory 0
        push_name(&mut exp_sec, "counter");
        exp_sec.push(0x03);
        push_leb_u32(&mut exp_sec, 0); // global 0
        push_section(&mut wasm, 7, &exp_sec);

        // Code section (10)
        let mut code_sec = Vec::new();
        push_leb_u32(&mut code_sec, 2);
        // Body 0: local.get 0; local.get 1; i32.add; end
        let body0: &[u8] = &[0x00, 0x20, 0x00, 0x20, 0x01, 0x6A, 0x0B];
        push_leb_u32(&mut code_sec, body0.len() as u32);
        code_sec.extend_from_slice(body0);
        // Body 1: local.get 0; local.get 1; call 0; i32.const 1; i32.add; end
        let body1: &[u8] = &[0x00, 0x20, 0x00, 0x20, 0x01, 0x10, 0x00, 0x41, 0x01, 0x6A, 0x0B];
        push_leb_u32(&mut code_sec, body1.len() as u32);
        code_sec.extend_from_slice(body1);
        push_section(&mut wasm, 10, &code_sec);

        // Data section (11): active segment at offset 16 writing b"WASM"
        let mut data_sec = Vec::new();
        push_leb_u32(&mut data_sec, 1);
        push_leb_u32(&mut data_sec, 0); // active, mem 0
        data_sec.push(0x41); // i32.const 16
        data_sec.push(16);
        data_sec.push(0x0B); // end
        push_leb_u32(&mut data_sec, 4);
        data_sec.extend_from_slice(b"WASM");
        push_section(&mut wasm, 11, &data_sec);

        wasm
    }

    #[test]
    fn test_wasm_binary_validation_valid_and_invalid() {
        let valid_empty = empty_wasm_header();
        assert!(WebAssembly::validate(&valid_empty));

        let rich = build_rich_sample_wasm();
        assert!(WebAssembly::validate(&rich));

        // Bad magic
        let mut bad_magic = valid_empty.clone();
        bad_magic[0] = b'X';
        assert!(!WebAssembly::validate(&bad_magic));
        assert!(matches!(
            WebAssembly::compile(&bad_magic),
            Err(WasmError::CompileError(_))
        ));

        // Bad version
        let mut bad_ver = valid_empty.clone();
        bad_ver[4] = 2;
        assert!(!WebAssembly::validate(&bad_ver));

        // Truncated header
        assert!(!WebAssembly::validate(&[0x00, 0x61, 0x73]));

        // Out-of-order sections (Export before Type)
        let mut out_of_order = empty_wasm_header();
        push_section(&mut out_of_order, 7, &[0x00]); // Export
        push_section(&mut out_of_order, 1, &[0x00]); // Type
        assert!(!WebAssembly::validate(&out_of_order));

        // Section length exceeds binary bounds
        let mut truncated_sec = empty_wasm_header();
        truncated_sec.push(1); // Type section
        truncated_sec.push(50); // claims 50 bytes
        truncated_sec.extend_from_slice(&[0x00, 0x01]);
        assert!(!WebAssembly::validate(&truncated_sec));
    }

    #[test]
    fn test_module_import_export_introspection() {
        let wasm = build_rich_sample_wasm();
        let module = WebAssembly::compile(&wasm).expect("rich sample should compile");

        let imports = WebAssembly::module_imports(&module);
        assert_eq!(imports.len(), 1);
        assert_eq!(imports[0].module, "env");
        assert_eq!(imports[0].name, "host_mul");
        assert_eq!(imports[0].kind, ExternKind::Function);

        let exports = WebAssembly::module_exports(&module);
        assert_eq!(exports.len(), 4);
        assert_eq!(exports[0].name, "add");
        assert_eq!(exports[0].kind, ExternKind::Function);
        assert_eq!(exports[1].name, "mul_plus_one");
        assert_eq!(exports[2].name, "mem");
        assert_eq!(exports[2].kind, ExternKind::Memory);
        assert_eq!(exports[3].name, "counter");
        assert_eq!(exports[3].kind, ExternKind::Global);
    }

    #[test]
    fn test_link_error_on_missing_and_mismatched_imports() {
        let wasm = build_rich_sample_wasm();

        // Missing import -> LinkError
        let empty_imports = ImportObject::new();
        let err = WebAssembly::instantiate(&wasm, &empty_imports)
            .err()
            .expect("missing import must fail");
        assert!(matches!(err, WasmError::LinkError(_)));

        // Kind mismatch (Memory instead of Function) -> LinkError
        let mut wrong_kind = ImportObject::new();
        let mem = Rc::new(RefCell::new(
            WasmMemory::new(MemoryDescriptor {
                initial: 1,
                maximum: Some(2),
                shared: false,
            })
            .unwrap(),
        ));
        wrong_kind.add_memory("env", "host_mul", mem);
        let err = WebAssembly::instantiate(&wasm, &wrong_kind)
            .err()
            .expect("kind mismatch must fail");
        assert!(matches!(err, WasmError::LinkError(_)));

        // Signature mismatch ((i32) -> i32 instead of (i32, i32) -> i32) -> LinkError
        let mut wrong_sig = ImportObject::new();
        wrong_sig.add_function(
            "env",
            "host_mul",
            FuncType {
                params: vec![WasmValType::I32],
                results: vec![WasmValType::I32],
            },
            |args| Ok(vec![args[0]]),
        );
        let err = WebAssembly::instantiate(&wasm, &wrong_sig)
            .err()
            .expect("signature mismatch must fail");
        assert!(matches!(err, WasmError::LinkError(_)));
    }

    #[test]
    fn test_instantiate_call_export_and_streaming() {
        let wasm = build_rich_sample_wasm();
        let mut imports = ImportObject::new();
        imports.add_function(
            "env",
            "host_mul",
            FuncType {
                params: vec![WasmValType::I32, WasmValType::I32],
                results: vec![WasmValType::I32],
            },
            |args| match (args[0], args[1]) {
                (WasmValue::I32(a), WasmValue::I32(b)) => Ok(vec![WasmValue::I32(a * b)]),
                _ => Err(WasmError::TypeError("bad args".to_string())),
            },
        );

        // Streaming rejects non-application/wasm MIME types
        assert!(matches!(
            WebAssembly::instantiate_streaming("application/octet-stream", &[&wasm], &imports),
            Err(WasmError::TypeError(_))
        ));

        // Streaming succeeds across split chunks with MIME parameter
        let mid = wasm.len() / 2;
        let mut src = WebAssembly::instantiate_streaming(
            "application/wasm; charset=utf-8",
            &[&wasm[..mid], &wasm[mid..]],
            &imports,
        )
        .expect("streaming instantiation should succeed");

        assert_eq!(
            src.instance
                .call_export("add", &[WasmValue::I32(19), WasmValue::I32(23)])
                .unwrap(),
            vec![WasmValue::I32(42)]
        );
        assert_eq!(
            src.instance
                .call_export("mul_plus_one", &[WasmValue::I32(6), WasmValue::I32(7)])
                .unwrap(),
            vec![WasmValue::I32(43)]
        );

        // Verify active data segment initialized memory at offset 16
        let mem = src.instance.exported_memory("mem").unwrap();
        assert_eq!(mem.borrow().read_bytes(16, 4).unwrap(), b"WASM");

        // Verify exported global initial value
        let counter = src.instance.exported_global("counter").unwrap();
        assert_eq!(counter.borrow().value(), WasmValue::I32(42));
    }

    #[test]
    fn test_memory_grow_caps_and_bounds_checked_io() {
        let mut mem = WasmMemory::new(MemoryDescriptor {
            initial: 1,
            maximum: Some(3),
            shared: false,
        })
        .unwrap();
        assert_eq!(mem.pages(), 1);
        assert_eq!(mem.byte_len(), PAGE_SIZE);

        mem.write_u32_le(1024, 0xDEAD_BEEF).unwrap();
        assert_eq!(mem.read_u32_le(1024).unwrap(), 0xDEAD_BEEF);

        // Out-of-bounds read/write fails with RuntimeError
        assert!(matches!(
            mem.read_u32_le(PAGE_SIZE - 2),
            Err(WasmError::RuntimeError(_))
        ));
        assert!(matches!(
            mem.write_bytes(PAGE_SIZE, &[1]),
            Err(WasmError::RuntimeError(_))
        ));

        // Grow within maximum returns previous page count
        assert_eq!(mem.grow(2).unwrap(), 1);
        assert_eq!(mem.pages(), 3);
        assert_eq!(mem.byte_len(), 3 * PAGE_SIZE);

        // Growing past maximum returns RangeError without mutating state
        assert!(matches!(mem.grow(1), Err(WasmError::RangeError(_))));
        assert_eq!(mem.pages(), 3);

        // Shared memory without maximum is rejected
        assert!(matches!(
            WasmMemory::new(MemoryDescriptor {
                initial: 1,
                maximum: None,
                shared: true,
            }),
            Err(WasmError::TypeError(_))
        ));

        // Exceeding MAX_WASM_PAGES is rejected
        assert!(matches!(
            WasmMemory::new(MemoryDescriptor {
                initial: MAX_WASM_PAGES + 1,
                maximum: None,
                shared: false,
            }),
            Err(WasmError::RangeError(_))
        ));
    }

    #[test]
    fn test_table_get_set_grow_and_type_checks() {
        let mut table = WasmTable::new(TableDescriptor {
            element: TableElementType::FuncRef,
            initial: 2,
            maximum: Some(4),
        })
        .unwrap();

        assert_eq!(table.length(), 2);
        assert_eq!(table.get(0).unwrap(), WasmValue::FuncRef(None));

        table.set(1, WasmValue::FuncRef(Some(7))).unwrap();
        assert_eq!(table.get(1).unwrap(), WasmValue::FuncRef(Some(7)));

        // Wrong reference type -> TypeError
        assert!(matches!(
            table.set(0, WasmValue::ExternRef(Some(99))),
            Err(WasmError::TypeError(_))
        ));

        // Out-of-bounds -> RangeError
        assert!(matches!(table.get(2), Err(WasmError::RangeError(_))));

        // Grow within maximum
        assert_eq!(
            table.grow(2, Some(WasmValue::FuncRef(Some(3)))).unwrap(),
            2
        );
        assert_eq!(table.length(), 4);
        assert_eq!(table.get(3).unwrap(), WasmValue::FuncRef(Some(3)));

        // Grow beyond maximum -> RangeError
        assert!(matches!(table.grow(1, None), Err(WasmError::RangeError(_))));
    }

    #[test]
    fn test_global_mutable_and_immutable_type_error() {
        let mut immut = WasmGlobal::new(
            GlobalDescriptor {
                val_type: WasmValType::I32,
                mutable: false,
            },
            WasmValue::I32(100),
        )
        .unwrap();
        assert_eq!(immut.value(), WasmValue::I32(100));
        assert!(matches!(
            immut.set_value(WasmValue::I32(200)),
            Err(WasmError::TypeError(_))
        ));
        assert_eq!(immut.value(), WasmValue::I32(100));

        let mut mutable = WasmGlobal::new(
            GlobalDescriptor {
                val_type: WasmValType::F64,
                mutable: true,
            },
            WasmValue::F64(3.5),
        )
        .unwrap();
        mutable.set_value(WasmValue::F64(7.25)).unwrap();
        assert_eq!(mutable.value(), WasmValue::F64(7.25));
        assert!(matches!(
            mutable.set_value(WasmValue::I32(1)),
            Err(WasmError::TypeError(_))
        ));
    }

    #[test]
    fn test_shared_array_buffer_coop_coep_gate() {
        let unisolated = CrossOriginIsolationPolicy::new(false);
        assert!(matches!(
            SharedArrayBuffer::new(64, unisolated),
            Err(WasmError::SecurityError(_))
        ));

        // Partial headers (missing COEP) must still deny SharedArrayBuffer
        let partial = CrossOriginIsolationPolicy::from_headers(Some("same-origin"), None);
        assert!(!partial.is_cross_origin_isolated());
        assert!(matches!(
            SharedArrayBuffer::new(64, partial),
            Err(WasmError::SecurityError(_))
        ));

        // Full COOP + COEP enables SharedArrayBuffer
        let isolated = CrossOriginIsolationPolicy::from_headers(
            Some("same-origin"),
            Some("require-corp"),
        );
        assert!(isolated.is_cross_origin_isolated());
        let sab = SharedArrayBuffer::new(64, isolated).unwrap();
        assert_eq!(sab.byte_length(), 64);

        // Cloned handle shares backing memory
        let sab_clone = sab.clone();
        sab.write_bytes(0, &[1, 2, 3, 4]).unwrap();
        assert_eq!(sab_clone.read_bytes(0, 4).unwrap(), vec![1, 2, 3, 4]);
    }

    #[test]
    fn test_atomics_rmw_and_cas_operations() {
        let isolated = CrossOriginIsolationPolicy::new(true);
        let sab = SharedArrayBuffer::new(16, isolated).unwrap();

        assert!(Atomics::is_lock_free(1));
        assert!(Atomics::is_lock_free(2));
        assert!(Atomics::is_lock_free(4));
        assert!(Atomics::is_lock_free(8));
        assert!(!Atomics::is_lock_free(3));
        assert!(!Atomics::is_lock_free(16));

        assert_eq!(Atomics::store(&sab, 0, 10).unwrap(), 10);
        assert_eq!(Atomics::load(&sab, 0).unwrap(), 10);

        assert_eq!(Atomics::add(&sab, 0, 5).unwrap(), 10);
        assert_eq!(Atomics::load(&sab, 0).unwrap(), 15);

        assert_eq!(Atomics::sub(&sab, 0, 3).unwrap(), 15);
        assert_eq!(Atomics::load(&sab, 0).unwrap(), 12); // 0b1100

        assert_eq!(Atomics::and(&sab, 0, 0b1010).unwrap(), 0b1100);
        assert_eq!(Atomics::load(&sab, 0).unwrap(), 0b1000);

        assert_eq!(Atomics::or(&sab, 0, 0b0011).unwrap(), 0b1000);
        assert_eq!(Atomics::load(&sab, 0).unwrap(), 0b1011);

        assert_eq!(Atomics::xor(&sab, 0, 0b1111).unwrap(), 0b1011);
        assert_eq!(Atomics::load(&sab, 0).unwrap(), 0b0100);

        assert_eq!(Atomics::exchange(&sab, 0, 99).unwrap(), 4);
        assert_eq!(Atomics::load(&sab, 0).unwrap(), 99);

        // CAS mismatch leaves value untouched and returns old value
        assert_eq!(Atomics::compare_exchange(&sab, 0, 50, 77).unwrap(), 99);
        assert_eq!(Atomics::load(&sab, 0).unwrap(), 99);

        // CAS match swaps value and returns old value
        assert_eq!(Atomics::compare_exchange(&sab, 0, 99, 77).unwrap(), 99);
        assert_eq!(Atomics::load(&sab, 0).unwrap(), 77);

        // Out-of-bounds index -> RangeError
        assert!(matches!(Atomics::load(&sab, 4), Err(WasmError::RangeError(_))));
    }

    #[test]
    fn test_atomics_wait_notify_fifo_and_timeout() {
        let isolated = CrossOriginIsolationPolicy::new(true);
        let sab = SharedArrayBuffer::new(16, isolated).unwrap();
        Atomics::store(&sab, 1, 7).unwrap();

        // NotEqual when expected != current
        assert_eq!(
            Atomics::wait(&sab, 1, 99, Some(10)).unwrap(),
            WaitResult::NotEqual
        );
        assert_eq!(
            Atomics::wait_enqueue(&sab, 1, 99).unwrap(),
            WaitTicket::NotEqual
        );

        // Enqueue 3 waiters in FIFO order
        let w1 = match Atomics::wait_enqueue(&sab, 1, 7).unwrap() {
            WaitTicket::Waiting(id) => id,
            _ => panic!("expected Waiting"),
        };
        let w2 = match Atomics::wait_enqueue(&sab, 1, 7).unwrap() {
            WaitTicket::Waiting(id) => id,
            _ => panic!("expected Waiting"),
        };
        let w3 = match Atomics::wait_enqueue(&sab, 1, 7).unwrap() {
            WaitTicket::Waiting(id) => id,
            _ => panic!("expected Waiting"),
        };
        assert_eq!(Atomics::waiter_count(&sab, 1).unwrap(), 3);

        // Notify 2 -> wakes w1 and w2; w3 remains waiting
        assert_eq!(Atomics::notify(&sab, 1, Some(2)).unwrap(), 2);
        assert_eq!(Atomics::waiter_count(&sab, 1).unwrap(), 1);
        assert_eq!(
            Atomics::poll_wait(&sab, 1, w1, 0, Some(100)).unwrap(),
            Some(WaitResult::Ok)
        );
        assert_eq!(
            Atomics::poll_wait(&sab, 1, w2, 0, Some(100)).unwrap(),
            Some(WaitResult::Ok)
        );
        // w3 still waiting before timeout, then times out at elapsed == timeout
        assert_eq!(
            Atomics::poll_wait(&sab, 1, w3, 50, Some(100)).unwrap(),
            None
        );
        assert_eq!(
            Atomics::poll_wait(&sab, 1, w3, 100, Some(100)).unwrap(),
            Some(WaitResult::TimedOut)
        );
        assert_eq!(Atomics::waiter_count(&sab, 1).unwrap(), 0);
    }

    #[test]
    fn test_start_section_executes_on_instantiation() {
        let mut wasm = empty_wasm_header();

        // Type 0: () -> ()
        let mut type_sec = Vec::new();
        push_leb_u32(&mut type_sec, 1);
        type_sec.push(0x60);
        push_leb_u32(&mut type_sec, 0);
        push_leb_u32(&mut type_sec, 0);
        push_section(&mut wasm, 1, &type_sec);

        // Function 0: type 0
        let mut func_sec = Vec::new();
        push_leb_u32(&mut func_sec, 1);
        push_leb_u32(&mut func_sec, 0);
        push_section(&mut wasm, 3, &func_sec);

        // Global 0: mutable i32 = 0
        let mut glob_sec = Vec::new();
        push_leb_u32(&mut glob_sec, 1);
        glob_sec.extend_from_slice(&[0x7F, 0x01, 0x41, 0x00, 0x0B]);
        push_section(&mut wasm, 6, &glob_sec);

        // Export "flag" -> global 0
        let mut exp_sec = Vec::new();
        push_leb_u32(&mut exp_sec, 1);
        push_name(&mut exp_sec, "flag");
        exp_sec.push(0x03);
        push_leb_u32(&mut exp_sec, 0);
        push_section(&mut wasm, 7, &exp_sec);

        // Start section (8): func 0
        let mut start_sec = Vec::new();
        push_leb_u32(&mut start_sec, 0);
        push_section(&mut wasm, 8, &start_sec);

        // Code section (10): i32.const 1; global.set 0; end
        let mut code_sec = Vec::new();
        push_leb_u32(&mut code_sec, 1);
        let body: &[u8] = &[0x00, 0x41, 0x01, 0x24, 0x00, 0x0B];
        push_leb_u32(&mut code_sec, body.len() as u32);
        code_sec.extend_from_slice(body);
        push_section(&mut wasm, 10, &code_sec);

        let src = WebAssembly::instantiate(&wasm, &ImportObject::new()).unwrap();
        let flag = src.instance.exported_global("flag").unwrap();
        assert_eq!(flag.borrow().value(), WasmValue::I32(1));
    }
}
