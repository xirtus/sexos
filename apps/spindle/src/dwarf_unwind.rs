// SPDX-License-Identifier: GPL-3.0-only
//! DWARF v4/v5 `.debug_line` LEB128 decoder and line-number program state
//! machine for Spindle's interactive debugger.
//!
//! Designed for `#![no_std]` + `alloc` targets with pure integer arithmetic
//! (soft-float safe):
//! - `read_uleb128` and `read_sleb128` with strict overflow and bounds checks.
//! - DWARF v4 and v5 `.debug_line` header parser (32-bit and 64-bit DWARF,
//!   include directories, file-name tables, and v5 content-type/form formats).
//! - Full line-number program state machine executing standard (`DW_LNS_*`),
//!   extended (`DW_LNE_set_address`, `DW_LNE_end_sequence`,
//!   `DW_LNE_define_file`, `DW_LNE_set_discriminator`), and special opcodes.
//! - `DwarfLineTable::lookup` / `resolve` performing O(log N) binary search
//!   from instruction address to `(file, line, column)` while honoring
//!   sequence end boundaries.

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Maximum number of line entries materialized from a single `.debug_line`
/// parse to prevent unbounded allocation on malformed input.
pub const MAX_LINE_ENTRIES: usize = 262_144;

/// Maximum number of directory or file table entries per compilation unit.
pub const MAX_TABLE_ENTRIES: usize = 65_536;

// ── DWARF Line Number Standard Opcodes (DW_LNS_*) ────────────────────────────
pub const DW_LNS_COPY: u8 = 0x01;
pub const DW_LNS_ADVANCE_PC: u8 = 0x02;
pub const DW_LNS_ADVANCE_LINE: u8 = 0x03;
pub const DW_LNS_SET_FILE: u8 = 0x04;
pub const DW_LNS_SET_COLUMN: u8 = 0x05;
pub const DW_LNS_NEGATE_STMT: u8 = 0x06;
pub const DW_LNS_SET_BASIC_BLOCK: u8 = 0x07;
pub const DW_LNS_CONST_ADD_PC: u8 = 0x08;
pub const DW_LNS_FIXED_ADVANCE_PC: u8 = 0x09;
pub const DW_LNS_SET_PROLOGUE_END: u8 = 0x0a;
pub const DW_LNS_SET_EPILOGUE_BEGIN: u8 = 0x0b;
pub const DW_LNS_SET_ISA: u8 = 0x0c;

// ── DWARF Line Number Extended Opcodes (DW_LNE_*) ────────────────────────────
pub const DW_LNE_END_SEQUENCE: u8 = 0x01;
pub const DW_LNE_SET_ADDRESS: u8 = 0x02;
pub const DW_LNE_DEFINE_FILE: u8 = 0x03;
pub const DW_LNE_SET_DISCRIMINATOR: u8 = 0x04;

// ── DWARF v5 Line Number Header Entry Content Types (DW_LNCT_*) ──────────────
pub const DW_LNCT_PATH: u64 = 0x01;
pub const DW_LNCT_DIRECTORY_INDEX: u64 = 0x02;

// ── DWARF v5 Attribute Form Encodings (DW_FORM_*) ────────────────────────────
pub const DW_FORM_DATA2: u64 = 0x05;
pub const DW_FORM_DATA4: u64 = 0x06;
pub const DW_FORM_DATA8: u64 = 0x07;
pub const DW_FORM_STRING: u64 = 0x08;
pub const DW_FORM_DATA1: u64 = 0x0b;
pub const DW_FORM_STRP: u64 = 0x0e;
pub const DW_FORM_UDATA: u64 = 0x0f;
pub const DW_FORM_DATA16: u64 = 0x1e;
pub const DW_FORM_LINE_STRP: u64 = 0x1f;

/// Errors returned while decoding LEB128 or DWARF `.debug_line` data.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DwarfError {
    /// Input slice ended unexpectedly.
    UnexpectedEof,
    /// LEB128 value exceeded 64-bit integer range.
    Leb128Overflow,
    /// DWARF `.debug_line` version is not v4 or v5.
    UnsupportedVersion(u16),
    /// Header field had an invalid value (e.g. zero `line_range` or `min_insn_len`).
    InvalidHeader(&'static str),
    /// Unsupported address size (only 4-byte and 8-byte addresses are supported).
    UnsupportedAddressSize(u8),
    /// Extended opcode length was zero or exceeded the unit boundary.
    InvalidExtendedOpcode,
    /// Unsupported DWARF v5 header entry form.
    UnsupportedForm(u64),
    /// C-string in header was not NUL-terminated before unit/header end.
    UnterminatedString,
    /// Table or line entry count exceeded safety limits.
    LimitExceeded,
}

/// A resolved source-location entry emitted by the DWARF line-number program.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LineEntry {
    pub addr: u64,
    pub file: String,
    pub line: u32,
    pub column: u32,
    pub is_stmt: bool,
}

/// Decodes an unsigned LEB128 integer from `data[*offset..]`, advancing
/// `*offset` past the decoded bytes.
pub fn read_uleb128(data: &[u8], offset: &mut usize) -> Result<u64, DwarfError> {
    let mut result: u64 = 0;
    let mut shift: u32 = 0;

    loop {
        let byte = *data.get(*offset).ok_or(DwarfError::UnexpectedEof)?;
        *offset += 1;

        let low = (byte & 0x7f) as u64;
        if shift == 63 && low > 1 {
            return Err(DwarfError::Leb128Overflow);
        }
        if shift >= 64 {
            return Err(DwarfError::Leb128Overflow);
        }

        result |= low << shift;
        if (byte & 0x80) == 0 {
            return Ok(result);
        }
        shift += 7;
    }
}

/// Decodes a signed LEB128 integer from `data[*offset..]`, advancing
/// `*offset` past the decoded bytes.
pub fn read_sleb128(data: &[u8], offset: &mut usize) -> Result<i64, DwarfError> {
    let mut result: u64 = 0;
    let mut shift: u32 = 0;

    loop {
        let byte = *data.get(*offset).ok_or(DwarfError::UnexpectedEof)?;
        *offset += 1;

        let low = (byte & 0x7f) as u64;
        if shift == 63 {
            // Only bit 0 is valid as the 64th bit; bits 1..=6 must match sign bit.
            let sign_bits = byte & 0x7f;
            if (byte & 0x80) != 0 || (sign_bits != 0x00 && sign_bits != 0x7f) {
                return Err(DwarfError::Leb128Overflow);
            }
            result |= (low & 1) << 63;
            return Ok(result as i64);
        }
        if shift >= 64 {
            return Err(DwarfError::Leb128Overflow);
        }

        result |= low << shift;
        shift += 7;

        if (byte & 0x80) == 0 {
            if shift < 64 && (byte & 0x40) != 0 {
                result |= (!0u64) << shift;
            }
            return Ok(result as i64);
        }
    }
}

/// Parsed DWARF `.debug_line` address-to-source table supporting O(log N)
/// binary search lookup.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DwarfLineTable {
    entries: Vec<LineEntry>,
    /// Exclusive upper-bound address for each entry in `entries`.
    end_addrs: Vec<u64>,
}

impl DwarfLineTable {
    /// Parses a `.debug_line` section containing one or more DWARF v4/v5
    /// line-number programs (defaulting to 8-byte addresses for DWARF v4).
    pub fn parse(data: &[u8]) -> Result<Self, DwarfError> {
        Self::parse_with_addr_size(data, 8)
    }

    /// Parses a `.debug_line` section with an explicit default address size
    /// (4 or 8 bytes) used by DWARF v4 units.
    pub fn parse_with_addr_size(data: &[u8], default_addr_size: u8) -> Result<Self, DwarfError> {
        if default_addr_size != 4 && default_addr_size != 8 {
            return Err(DwarfError::UnsupportedAddressSize(default_addr_size));
        }
        if data.is_empty() {
            return Err(DwarfError::UnexpectedEof);
        }

        let mut rows: Vec<(LineEntry, u64)> = Vec::new();
        let mut cursor = 0usize;

        while cursor < data.len() {
            let unit_end = parse_single_unit(data, &mut cursor, default_addr_size, &mut rows)?;
            cursor = unit_end;
        }

        // Stable sort by start address so binary search works across multiple
        // sequences and compilation units while preserving emission order for
        // identical addresses.
        rows.sort_by_key(|(entry, _end)| entry.addr);

        let mut entries = Vec::with_capacity(rows.len());
        let mut end_addrs = Vec::with_capacity(rows.len());
        for (entry, end_addr) in rows {
            entries.push(entry);
            end_addrs.push(end_addr);
        }

        Ok(Self { entries, end_addrs })
    }

    /// Returns all sorted line entries in the table.
    pub fn entries(&self) -> &[LineEntry] {
        &self.entries
    }

    /// Returns the number of line entries in the table.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` if the table contains no line entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Looks up the `LineEntry` covering `addr` via O(log N) binary search.
    ///
    /// Returns `None` if `addr` precedes all entries or falls outside every
    /// sequence's `[start, end_sequence)` address interval.
    pub fn lookup(&self, addr: u64) -> Option<&LineEntry> {
        let idx = self.entries.partition_point(|e| e.addr <= addr);
        if idx == 0 {
            return None;
        }
        let i = idx - 1;
        if addr < self.end_addrs[i] {
            Some(&self.entries[i])
        } else {
            None
        }
    }

    /// Convenience wrapper resolving `addr` directly to `(file, line, column)`.
    pub fn resolve(&self, addr: u64) -> Option<(&str, u32, u32)> {
        let e = self.lookup(addr)?;
        Some((e.file.as_str(), e.line, e.column))
    }
}

// ── Compilation Unit Header & State Machine ──────────────────────────────────

struct FileRecord {
    name: String,
    dir_index: u64,
}

struct LineHeader {
    version: u16,
    address_size: u8,
    min_insn_len: u8,
    max_ops_per_insn: u8,
    default_is_stmt: bool,
    line_base: i8,
    line_range: u8,
    opcode_base: u8,
    standard_opcode_lengths: Vec<u8>,
    directories: Vec<String>,
    files: Vec<FileRecord>,
}

impl LineHeader {
    fn resolve_file_path(&self, file_idx: u64) -> String {
        let rec = if self.version >= 5 {
            // DWARF v5 file table is 0-based.
            self.files.get(file_idx as usize)
        } else {
            // DWARF v4 file table is 1-based.
            if file_idx == 0 {
                None
            } else {
                self.files.get((file_idx - 1) as usize)
            }
        };

        let Some(rec) = rec else {
            return String::from("<unknown>");
        };

        if rec.name.starts_with('/') {
            return rec.name.clone();
        }

        let dir = if self.version >= 5 {
            self.directories.get(rec.dir_index as usize)
        } else if rec.dir_index == 0 {
            None
        } else {
            self.directories.get((rec.dir_index - 1) as usize)
        };

        match dir {
            Some(d) if !d.is_empty() => {
                if d.ends_with('/') {
                    format!("{}{}", d, rec.name)
                } else {
                    format!("{}/{}", d, rec.name)
                }
            }
            _ => rec.name.clone(),
        }
    }
}

struct MachineState {
    address: u64,
    op_index: u64,
    file: u64,
    line: u32,
    column: u32,
    is_stmt: bool,
    basic_block: bool,
    end_sequence: bool,
    prologue_end: bool,
    epilogue_begin: bool,
    isa: u64,
    discriminator: u64,
}

impl MachineState {
    fn new(default_is_stmt: bool) -> Self {
        Self {
            address: 0,
            op_index: 0,
            file: 1,
            line: 1,
            column: 0,
            is_stmt: default_is_stmt,
            basic_block: false,
            end_sequence: false,
            prologue_end: false,
            epilogue_begin: false,
            isa: 0,
            discriminator: 0,
        }
    }

    fn reset(&mut self, default_is_stmt: bool) {
        *self = Self::new(default_is_stmt);
    }

    fn advance_pc(&mut self, operation_advance: u64, min_insn_len: u8, max_ops_per_insn: u8) {
        let max_ops = max_ops_per_insn as u64;
        let total_ops = self.op_index.saturating_add(operation_advance);
        let addr_delta = (min_insn_len as u64).saturating_mul(total_ops / max_ops);
        self.address = self.address.saturating_add(addr_delta);
        self.op_index = total_ops % max_ops;
    }

    fn advance_line(&mut self, delta: i64) {
        let next = (self.line as i64).saturating_add(delta);
        self.line = if next < 0 {
            0
        } else if next > u32::MAX as i64 {
            u32::MAX
        } else {
            next as u32
        };
    }

    fn snapshot(&self, header: &LineHeader) -> LineEntry {
        LineEntry {
            addr: self.address,
            file: header.resolve_file_path(self.file),
            line: self.line,
            column: self.column,
            is_stmt: self.is_stmt,
        }
    }
}

fn parse_single_unit(
    data: &[u8],
    offset: &mut usize,
    default_addr_size: u8,
    out_rows: &mut Vec<(LineEntry, u64)>,
) -> Result<usize, DwarfError> {
    let initial_len = read_u32_le(data, offset)?;
    let (is_64bit, unit_len) = if initial_len == 0xffff_ffff {
        (true, read_u64_le(data, offset)? as usize)
    } else {
        (false, initial_len as usize)
    };

    let unit_end = offset
        .checked_add(unit_len)
        .ok_or(DwarfError::UnexpectedEof)?;
    if unit_end > data.len() {
        return Err(DwarfError::UnexpectedEof);
    }
    let unit = &data[..unit_end];

    let version = read_u16_le(unit, offset)?;
    if version != 4 && version != 5 {
        return Err(DwarfError::UnsupportedVersion(version));
    }

    let address_size = if version >= 5 {
        let addr_sz = read_u8(unit, offset)?;
        let _seg_sel_sz = read_u8(unit, offset)?;
        if addr_sz != 4 && addr_sz != 8 {
            return Err(DwarfError::UnsupportedAddressSize(addr_sz));
        }
        addr_sz
    } else {
        default_addr_size
    };

    let header_len = if is_64bit {
        read_u64_le(unit, offset)? as usize
    } else {
        read_u32_le(unit, offset)? as usize
    };

    let program_start = offset
        .checked_add(header_len)
        .ok_or(DwarfError::UnexpectedEof)?;
    if program_start > unit_end {
        return Err(DwarfError::UnexpectedEof);
    }

    let min_insn_len = read_u8(unit, offset)?;
    if min_insn_len == 0 {
        return Err(DwarfError::InvalidHeader("minimum_instruction_length == 0"));
    }
    let max_ops_per_insn = read_u8(unit, offset)?;
    if max_ops_per_insn == 0 {
        return Err(DwarfError::InvalidHeader("maximum_operations_per_instruction == 0"));
    }
    let default_is_stmt = read_u8(unit, offset)? != 0;
    let line_base = read_u8(unit, offset)? as i8;
    let line_range = read_u8(unit, offset)?;
    if line_range == 0 {
        return Err(DwarfError::InvalidHeader("line_range == 0"));
    }
    let opcode_base = read_u8(unit, offset)?;
    if opcode_base == 0 {
        return Err(DwarfError::InvalidHeader("opcode_base == 0"));
    }

    let std_count = (opcode_base - 1) as usize;
    let mut standard_opcode_lengths = Vec::with_capacity(std_count);
    for _ in 0..std_count {
        standard_opcode_lengths.push(read_u8(unit, offset)?);
    }

    let header_slice = &unit[..program_start];
    let (directories, files) = if version >= 5 {
        parse_v5_tables(header_slice, offset, is_64bit)?
    } else {
        parse_v4_tables(header_slice, offset)?
    };

    let mut header = LineHeader {
        version,
        address_size,
        min_insn_len,
        max_ops_per_insn,
        default_is_stmt,
        line_base,
        line_range,
        opcode_base,
        standard_opcode_lengths,
        directories,
        files,
    };

    // Execute line-number program from `program_start` to `unit_end`.
    *offset = program_start;
    execute_program(unit, offset, &mut header, out_rows)?;
    Ok(unit_end)
}

fn parse_v4_tables(
    header: &[u8],
    offset: &mut usize,
) -> Result<(Vec<String>, Vec<FileRecord>), DwarfError> {
    let mut directories = Vec::new();
    loop {
        let s = read_cstr(header, offset)?;
        if s.is_empty() {
            break;
        }
        if directories.len() >= MAX_TABLE_ENTRIES {
            return Err(DwarfError::LimitExceeded);
        }
        directories.push(s);
    }

    let mut files = Vec::new();
    loop {
        let name = read_cstr(header, offset)?;
        if name.is_empty() {
            break;
        }
        let dir_index = read_uleb128(header, offset)?;
        let _mtime = read_uleb128(header, offset)?;
        let _size = read_uleb128(header, offset)?;
        if files.len() >= MAX_TABLE_ENTRIES {
            return Err(DwarfError::LimitExceeded);
        }
        files.push(FileRecord { name, dir_index });
    }

    Ok((directories, files))
}

fn parse_v5_tables(
    header: &[u8],
    offset: &mut usize,
    is_64bit: bool,
) -> Result<(Vec<String>, Vec<FileRecord>), DwarfError> {
    // Directories
    let dir_fmt_count = read_u8(header, offset)? as usize;
    let mut dir_formats = Vec::with_capacity(dir_fmt_count);
    for _ in 0..dir_fmt_count {
        let ct = read_uleb128(header, offset)?;
        let form = read_uleb128(header, offset)?;
        dir_formats.push((ct, form));
    }
    let dir_count = read_uleb128(header, offset)? as usize;
    if dir_count > MAX_TABLE_ENTRIES {
        return Err(DwarfError::LimitExceeded);
    }
    let mut directories = Vec::with_capacity(dir_count);
    for _ in 0..dir_count {
        let mut path = String::new();
        for &(ct, form) in &dir_formats {
            let val = read_form_value(header, offset, form, is_64bit)?;
            if ct == DW_LNCT_PATH {
                if let FormVal::Str(s) = val {
                    path = s;
                }
            }
        }
        directories.push(path);
    }

    // Files
    let file_fmt_count = read_u8(header, offset)? as usize;
    let mut file_formats = Vec::with_capacity(file_fmt_count);
    for _ in 0..file_fmt_count {
        let ct = read_uleb128(header, offset)?;
        let form = read_uleb128(header, offset)?;
        file_formats.push((ct, form));
    }
    let file_count = read_uleb128(header, offset)? as usize;
    if file_count > MAX_TABLE_ENTRIES {
        return Err(DwarfError::LimitExceeded);
    }
    let mut files = Vec::with_capacity(file_count);
    for _ in 0..file_count {
        let mut name = String::new();
        let mut dir_index = 0u64;
        for &(ct, form) in &file_formats {
            let val = read_form_value(header, offset, form, is_64bit)?;
            match ct {
                DW_LNCT_PATH => {
                    if let FormVal::Str(s) = val {
                        name = s;
                    }
                }
                DW_LNCT_DIRECTORY_INDEX => {
                    if let FormVal::U64(n) = val {
                        dir_index = n;
                    }
                }
                _ => {}
            }
        }
        files.push(FileRecord { name, dir_index });
    }

    Ok((directories, files))
}

enum FormVal {
    Str(String),
    U64(u64),
    Ignored,
}

fn read_form_value(
    data: &[u8],
    offset: &mut usize,
    form: u64,
    is_64bit: bool,
) -> Result<FormVal, DwarfError> {
    match form {
        DW_FORM_STRING => Ok(FormVal::Str(read_cstr(data, offset)?)),
        DW_FORM_DATA1 => Ok(FormVal::U64(read_u8(data, offset)? as u64)),
        DW_FORM_DATA2 => Ok(FormVal::U64(read_u16_le(data, offset)? as u64)),
        DW_FORM_DATA4 => Ok(FormVal::U64(read_u32_le(data, offset)? as u64)),
        DW_FORM_DATA8 => Ok(FormVal::U64(read_u64_le(data, offset)?)),
        DW_FORM_UDATA => Ok(FormVal::U64(read_uleb128(data, offset)?)),
        DW_FORM_DATA16 => {
            let end = offset.checked_add(16).ok_or(DwarfError::UnexpectedEof)?;
            if end > data.len() {
                return Err(DwarfError::UnexpectedEof);
            }
            *offset = end;
            Ok(FormVal::Ignored)
        }
        DW_FORM_STRP | DW_FORM_LINE_STRP => {
            let str_off = if is_64bit {
                read_u64_le(data, offset)?
            } else {
                read_u32_le(data, offset)? as u64
            };
            Ok(FormVal::Str(format!("<strp:0x{:x}>", str_off)))
        }
        other => Err(DwarfError::UnsupportedForm(other)),
    }
}

fn execute_program(
    unit: &[u8],
    offset: &mut usize,
    header: &mut LineHeader,
    out_rows: &mut Vec<(LineEntry, u64)>,
) -> Result<(), DwarfError> {
    let mut state = MachineState::new(header.default_is_stmt);
    let mut seq_entries: Vec<LineEntry> = Vec::new();

    while *offset < unit.len() {
        let opcode = read_u8(unit, offset)?;

        if opcode == 0 {
            // Extended opcode
            let ext_len = read_uleb128(unit, offset)? as usize;
            if ext_len == 0 {
                return Err(DwarfError::InvalidExtendedOpcode);
            }
            let ext_end = offset
                .checked_add(ext_len)
                .ok_or(DwarfError::InvalidExtendedOpcode)?;
            if ext_end > unit.len() {
                return Err(DwarfError::UnexpectedEof);
            }
            let ext_slice = &unit[..ext_end];
            let sub_opcode = read_u8(ext_slice, offset)?;

            match sub_opcode {
                DW_LNE_END_SEQUENCE => {
                    state.end_sequence = true;
                    flush_sequence(&mut seq_entries, Some(state.address), out_rows)?;
                    state.reset(header.default_is_stmt);
                }
                DW_LNE_SET_ADDRESS => {
                    state.address = match header.address_size {
                        4 => read_u32_le(ext_slice, offset)? as u64,
                        8 => read_u64_le(ext_slice, offset)?,
                        sz => return Err(DwarfError::UnsupportedAddressSize(sz)),
                    };
                    state.op_index = 0;
                }
                DW_LNE_DEFINE_FILE => {
                    let name = read_cstr(ext_slice, offset)?;
                    let dir_index = read_uleb128(ext_slice, offset)?;
                    let _mtime = read_uleb128(ext_slice, offset)?;
                    let _size = read_uleb128(ext_slice, offset)?;
                    if header.files.len() >= MAX_TABLE_ENTRIES {
                        return Err(DwarfError::LimitExceeded);
                    }
                    header.files.push(FileRecord { name, dir_index });
                }
                DW_LNE_SET_DISCRIMINATOR => {
                    state.discriminator = read_uleb128(ext_slice, offset)?;
                }
                _ => {
                    // Unknown extended opcode: skip remaining payload bytes safely.
                }
            }
            *offset = ext_end;
        } else if opcode < header.opcode_base {
            // Standard opcode
            match opcode {
                DW_LNS_COPY => {
                    push_seq_entry(&mut seq_entries, state.snapshot(header), out_rows.len())?;
                    state.basic_block = false;
                    state.prologue_end = false;
                    state.epilogue_begin = false;
                    state.discriminator = 0;
                }
                DW_LNS_ADVANCE_PC => {
                    let adv = read_uleb128(unit, offset)?;
                    state.advance_pc(adv, header.min_insn_len, header.max_ops_per_insn);
                }
                DW_LNS_ADVANCE_LINE => {
                    let delta = read_sleb128(unit, offset)?;
                    state.advance_line(delta);
                }
                DW_LNS_SET_FILE => {
                    state.file = read_uleb128(unit, offset)?;
                }
                DW_LNS_SET_COLUMN => {
                    let col = read_uleb128(unit, offset)?;
                    state.column = col.min(u32::MAX as u64) as u32;
                }
                DW_LNS_NEGATE_STMT => {
                    state.is_stmt = !state.is_stmt;
                }
                DW_LNS_SET_BASIC_BLOCK => {
                    state.basic_block = true;
                }
                DW_LNS_CONST_ADD_PC => {
                    let adjusted = (255u8 - header.opcode_base) as u64;
                    let op_adv = adjusted / (header.line_range as u64);
                    state.advance_pc(op_adv, header.min_insn_len, header.max_ops_per_insn);
                }
                DW_LNS_FIXED_ADVANCE_PC => {
                    let delta = read_u16_le(unit, offset)? as u64;
                    state.address = state.address.saturating_add(delta);
                    state.op_index = 0;
                }
                DW_LNS_SET_PROLOGUE_END => {
                    state.prologue_end = true;
                }
                DW_LNS_SET_EPILOGUE_BEGIN => {
                    state.epilogue_begin = true;
                }
                DW_LNS_SET_ISA => {
                    state.isa = read_uleb128(unit, offset)?;
                }
                other => {
                    // Vendor/unknown standard opcode: skip declared ULEB128 operands.
                    let nargs = header
                        .standard_opcode_lengths
                        .get((other - 1) as usize)
                        .copied()
                        .unwrap_or(0);
                    for _ in 0..nargs {
                        let _ = read_uleb128(unit, offset)?;
                    }
                }
            }
        } else {
            // Special opcode
            let adjusted = (opcode - header.opcode_base) as u64;
            let op_advance = adjusted / (header.line_range as u64);
            let line_inc = (header.line_base as i64) + (adjusted % (header.line_range as u64)) as i64;
            state.advance_pc(op_advance, header.min_insn_len, header.max_ops_per_insn);
            state.advance_line(line_inc);

            push_seq_entry(&mut seq_entries, state.snapshot(header), out_rows.len())?;
            state.basic_block = false;
            state.prologue_end = false;
            state.epilogue_begin = false;
            state.discriminator = 0;
        }
    }

    // Flush any unterminated trailing sequence.
    if !seq_entries.is_empty() {
        flush_sequence(&mut seq_entries, None, out_rows)?;
    }
    Ok(())
}

fn push_seq_entry(
    seq: &mut Vec<LineEntry>,
    entry: LineEntry,
    existing_total: usize,
) -> Result<(), DwarfError> {
    if existing_total.saturating_add(seq.len()) >= MAX_LINE_ENTRIES {
        return Err(DwarfError::LimitExceeded);
    }
    seq.push(entry);
    Ok(())
}

fn flush_sequence(
    seq: &mut Vec<LineEntry>,
    seq_end_addr: Option<u64>,
    out_rows: &mut Vec<(LineEntry, u64)>,
) -> Result<(), DwarfError> {
    let n = seq.len();
    for i in 0..n {
        let next_addr = if i + 1 < n {
            seq[i + 1].addr
        } else {
            seq_end_addr.unwrap_or(u64::MAX)
        };
        let end_addr = next_addr.max(seq[i].addr);
        out_rows.push((seq[i].clone(), end_addr));
    }
    seq.clear();
    Ok(())
}

// ── Bounds-Checked Little-Endian Readers ─────────────────────────────────────

#[inline]
fn read_u8(data: &[u8], offset: &mut usize) -> Result<u8, DwarfError> {
    let b = *data.get(*offset).ok_or(DwarfError::UnexpectedEof)?;
    *offset += 1;
    Ok(b)
}

#[inline]
fn read_u16_le(data: &[u8], offset: &mut usize) -> Result<u16, DwarfError> {
    let end = offset.checked_add(2).ok_or(DwarfError::UnexpectedEof)?;
    let slice = data.get(*offset..end).ok_or(DwarfError::UnexpectedEof)?;
    *offset = end;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

#[inline]
fn read_u32_le(data: &[u8], offset: &mut usize) -> Result<u32, DwarfError> {
    let end = offset.checked_add(4).ok_or(DwarfError::UnexpectedEof)?;
    let slice = data.get(*offset..end).ok_or(DwarfError::UnexpectedEof)?;
    *offset = end;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

#[inline]
fn read_u64_le(data: &[u8], offset: &mut usize) -> Result<u64, DwarfError> {
    let end = offset.checked_add(8).ok_or(DwarfError::UnexpectedEof)?;
    let slice = data.get(*offset..end).ok_or(DwarfError::UnexpectedEof)?;
    *offset = end;
    Ok(u64::from_le_bytes([
        slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
    ]))
}

fn read_cstr(data: &[u8], offset: &mut usize) -> Result<String, DwarfError> {
    let start = *offset;
    let rel = data
        .get(start..)
        .ok_or(DwarfError::UnexpectedEof)?
        .iter()
        .position(|&b| b == 0)
        .ok_or(DwarfError::UnterminatedString)?;
    let bytes = &data[start..start + rel];
    *offset = start + rel + 1;
    Ok(String::from_utf8_lossy(bytes).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    /// Helper to encode ULEB128 for synthetic DWARF test fixtures.
    fn push_uleb128(out: &mut Vec<u8>, mut val: u64) {
        loop {
            let mut b = (val & 0x7f) as u8;
            val >>= 7;
            if val != 0 {
                b |= 0x80;
            }
            out.push(b);
            if val == 0 {
                break;
            }
        }
    }

    /// Helper to encode SLEB128 for synthetic DWARF test fixtures.
    fn push_sleb128(out: &mut Vec<u8>, mut val: i64) {
        loop {
            let mut b = (val & 0x7f) as u8;
            val >>= 7;
            let done = (val == 0 && (b & 0x40) == 0) || (val == -1 && (b & 0x40) != 0);
            if !done {
                b |= 0x80;
            }
            out.push(b);
            if done {
                break;
            }
        }
    }

    /// Builds a synthetic DWARF v4 `.debug_line` unit.
    fn build_synthetic_v4_unit() -> Vec<u8> {
        let mut header_body = Vec::new();
        // min_insn_len = 1, max_ops_per_insn = 1, default_is_stmt = 1
        header_body.push(1);
        header_body.push(1);
        header_body.push(1);
        // line_base = -5, line_range = 14, opcode_base = 13
        header_body.push((-5i8) as u8);
        header_body.push(14);
        header_body.push(13);
        // standard_opcode_lengths (12 entries for opcodes 1..=12)
        header_body.extend_from_slice(&[0, 1, 1, 1, 1, 0, 0, 0, 1, 0, 0, 1]);

        // include_directories (1-based): dir 1 = "src"
        header_body.extend_from_slice(b"src\0");
        header_body.push(0); // terminator

        // file_names (1-based):
        // file 1 = ("main.rs", dir 1)
        header_body.extend_from_slice(b"main.rs\0");
        push_uleb128(&mut header_body, 1);
        push_uleb128(&mut header_body, 0);
        push_uleb128(&mut header_body, 0);
        // file 2 = ("util.rs", dir 1)
        header_body.extend_from_slice(b"util.rs\0");
        push_uleb128(&mut header_body, 1);
        push_uleb128(&mut header_body, 0);
        push_uleb128(&mut header_body, 0);
        header_body.push(0); // terminator

        // Line-number program:
        let mut prog = Vec::new();
        // DW_LNE_set_address(0x401000)
        prog.push(0);
        push_uleb128(&mut prog, 9);
        prog.push(DW_LNE_SET_ADDRESS);
        prog.extend_from_slice(&0x401000u64.to_le_bytes());

        // DW_LNS_advance_line(+9) -> line = 10
        prog.push(DW_LNS_ADVANCE_LINE);
        push_sleb128(&mut prog, 9);
        // DW_LNS_set_column(4)
        prog.push(DW_LNS_SET_COLUMN);
        push_uleb128(&mut prog, 4);
        // DW_LNS_copy -> emit (0x401000, "src/main.rs", 10, 4, is_stmt=true)
        prog.push(DW_LNS_COPY);

        // Special opcode: addr_adv = 4, line_inc = +2 -> adjusted = 4*14 + (2 - (-5)) = 63, opcode = 13 + 63 = 76
        // emit (0x401004, "src/main.rs", 12, 4, is_stmt=true)
        prog.push(76);

        // Switch to file 2, negate is_stmt, advance_pc(+6), advance_line(-3) -> line = 9, col = 8
        prog.push(DW_LNS_SET_FILE);
        push_uleb128(&mut prog, 2);
        prog.push(DW_LNS_NEGATE_STMT);
        prog.push(DW_LNS_ADVANCE_PC);
        push_uleb128(&mut prog, 6);
        prog.push(DW_LNS_ADVANCE_LINE);
        push_sleb128(&mut prog, -3);
        prog.push(DW_LNS_SET_COLUMN);
        push_uleb128(&mut prog, 8);
        // DW_LNS_copy -> emit (0x40100a, "src/util.rs", 9, 8, is_stmt=false)
        prog.push(DW_LNS_COPY);

        // Advance PC by 6 -> 0x401010 and emit DW_LNE_end_sequence
        prog.push(DW_LNS_FIXED_ADVANCE_PC);
        prog.extend_from_slice(&6u16.to_le_bytes());
        prog.push(0);
        push_uleb128(&mut prog, 1);
        prog.push(DW_LNE_END_SEQUENCE);

        // Assemble unit
        let mut unit_body = Vec::new();
        unit_body.extend_from_slice(&4u16.to_le_bytes()); // version 4
        unit_body.extend_from_slice(&(header_body.len() as u32).to_le_bytes());
        unit_body.extend_from_slice(&header_body);
        unit_body.extend_from_slice(&prog);

        let mut out = Vec::new();
        out.extend_from_slice(&(unit_body.len() as u32).to_le_bytes());
        out.extend_from_slice(&unit_body);
        out
    }

    /// Builds a synthetic DWARF v5 `.debug_line` unit.
    fn build_synthetic_v5_unit() -> Vec<u8> {
        let mut header_body = Vec::new();
        header_body.push(1); // min_insn_len
        header_body.push(1); // max_ops_per_insn
        header_body.push(1); // default_is_stmt
        header_body.push((-5i8) as u8); // line_base
        header_body.push(14); // line_range
        header_body.push(13); // opcode_base
        header_body.extend_from_slice(&[0, 1, 1, 1, 1, 0, 0, 0, 1, 0, 0, 1]);

        // v5 directory table: 1 format (DW_LNCT_PATH, DW_FORM_STRING), 1 dir ("kernel")
        header_body.push(1);
        push_uleb128(&mut header_body, DW_LNCT_PATH);
        push_uleb128(&mut header_body, DW_FORM_STRING);
        push_uleb128(&mut header_body, 1);
        header_body.extend_from_slice(b"kernel\0");

        // v5 file table: 2 formats (PATH/STRING, DIR_INDEX/UDATA), 2 files (0-based!)
        header_body.push(2);
        push_uleb128(&mut header_body, DW_LNCT_PATH);
        push_uleb128(&mut header_body, DW_FORM_STRING);
        push_uleb128(&mut header_body, DW_LNCT_DIRECTORY_INDEX);
        push_uleb128(&mut header_body, DW_FORM_UDATA);
        push_uleb128(&mut header_body, 2);
        // file 0: ("boot.rs", dir 0)
        header_body.extend_from_slice(b"boot.rs\0");
        push_uleb128(&mut header_body, 0);
        // file 1: ("trap.rs", dir 0)
        header_body.extend_from_slice(b"trap.rs\0");
        push_uleb128(&mut header_body, 0);

        let mut prog = Vec::new();
        // DW_LNE_set_address(0xffff800000100000)
        prog.push(0);
        push_uleb128(&mut prog, 9);
        prog.push(DW_LNE_SET_ADDRESS);
        prog.extend_from_slice(&0xffff_8000_0010_0000u64.to_le_bytes());

        // Default file is 1 ("kernel/trap.rs"), set line = 42, col = 2
        prog.push(DW_LNS_ADVANCE_LINE);
        push_sleb128(&mut prog, 41);
        prog.push(DW_LNS_SET_COLUMN);
        push_uleb128(&mut prog, 2);
        prog.push(DW_LNS_COPY);

        // Advance PC by 16 and end sequence
        prog.push(DW_LNS_ADVANCE_PC);
        push_uleb128(&mut prog, 16);
        prog.push(0);
        push_uleb128(&mut prog, 1);
        prog.push(DW_LNE_END_SEQUENCE);

        let mut unit_body = Vec::new();
        unit_body.extend_from_slice(&5u16.to_le_bytes()); // version 5
        unit_body.push(8); // address_size
        unit_body.push(0); // segment_selector_size
        unit_body.extend_from_slice(&(header_body.len() as u32).to_le_bytes());
        unit_body.extend_from_slice(&header_body);
        unit_body.extend_from_slice(&prog);

        let mut out = Vec::new();
        out.extend_from_slice(&(unit_body.len() as u32).to_le_bytes());
        out.extend_from_slice(&unit_body);
        out
    }

    #[test]
    fn uleb128_decode_values_and_overflow() {
        let cases: &[(u64, &[u8])] = &[
            (0, &[0x00]),
            (1, &[0x01]),
            (127, &[0x7f]),
            (128, &[0x80, 0x01]),
            (624_485, &[0xe5, 0x8e, 0x26]),
            (u64::MAX, &[0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x01]),
        ];
        for &(expected, bytes) in cases {
            let mut off = 0;
            assert_eq!(read_uleb128(bytes, &mut off), Ok(expected));
            assert_eq!(off, bytes.len());
        }

        // Overflow (10th byte has value 2 -> bit 64 set)
        let overflow = [0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x02];
        let mut off = 0;
        assert_eq!(read_uleb128(&overflow, &mut off), Err(DwarfError::Leb128Overflow));

        // Truncated (continuation bit set on final byte)
        let mut off = 0;
        assert_eq!(read_uleb128(&[0x80], &mut off), Err(DwarfError::UnexpectedEof));
    }

    #[test]
    fn sleb128_decode_values_and_overflow() {
        let cases: &[(i64, &[u8])] = &[
            (0, &[0x00]),
            (1, &[0x01]),
            (-1, &[0x7f]),
            (-2, &[0x7e]),
            (63, &[0x3f]),
            (-64, &[0x40]),
            (64, &[0xc0, 0x00]),
            (-65, &[0xbf, 0x7f]),
            (-123_456, &[0xc0, 0xbb, 0x78]),
            (i64::MAX, &[0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00]),
            (i64::MIN, &[0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x7f]),
        ];
        for &(expected, bytes) in cases {
            let mut off = 0;
            assert_eq!(read_sleb128(bytes, &mut off), Ok(expected));
            assert_eq!(off, bytes.len());
        }

        // Invalid 10th byte
        let bad = [0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x02];
        let mut off = 0;
        assert_eq!(read_sleb128(&bad, &mut off), Err(DwarfError::Leb128Overflow));

        // Truncated
        let mut off = 0;
        assert_eq!(read_sleb128(&[0xc0], &mut off), Err(DwarfError::UnexpectedEof));
    }

    #[test]
    fn dwarf_v4_program_execution_and_binary_search() {
        let data = build_synthetic_v4_unit();
        let table = DwarfLineTable::parse(&data).expect("parse v4 .debug_line");
        assert_eq!(table.len(), 3);

        // Before sequence start
        assert_eq!(table.resolve(0x400fff), None);

        // Exact start and interior of first entry [0x401000, 0x401004)
        assert_eq!(table.resolve(0x401000), Some(("src/main.rs", 10, 4)));
        assert_eq!(table.resolve(0x401003), Some(("src/main.rs", 10, 4)));
        assert!(table.lookup(0x401000).unwrap().is_stmt);

        // Second entry from special opcode [0x401004, 0x40100a)
        assert_eq!(table.resolve(0x401004), Some(("src/main.rs", 12, 4)));
        assert_eq!(table.resolve(0x401009), Some(("src/main.rs", 12, 4)));

        // Third entry in util.rs [0x40100a, 0x401010) with is_stmt = false
        assert_eq!(table.resolve(0x40100a), Some(("src/util.rs", 9, 8)));
        assert_eq!(table.resolve(0x40100f), Some(("src/util.rs", 9, 8)));
        assert!(!table.lookup(0x40100a).unwrap().is_stmt);

        // At and past DW_LNE_end_sequence (0x401010) -> None
        assert_eq!(table.resolve(0x401010), None);
        assert_eq!(table.resolve(0x500000), None);
    }

    #[test]
    fn dwarf_v5_program_and_multi_unit_lookup() {
        let mut combined = build_synthetic_v4_unit();
        combined.extend_from_slice(&build_synthetic_v5_unit());

        let table = DwarfLineTable::parse(&combined).expect("parse v4+v5 .debug_line");
        assert_eq!(table.len(), 4);

        // v4 entry still resolves
        assert_eq!(table.resolve(0x401005), Some(("src/main.rs", 12, 4)));
        // Gap between units returns None
        assert_eq!(table.resolve(0x500000), None);
        // v5 entry resolves
        assert_eq!(
            table.resolve(0xffff_8000_0010_0008),
            Some(("kernel/trap.rs", 42, 2))
        );
        // Past v5 end_sequence returns None
        assert_eq!(table.resolve(0xffff_8000_0010_0010), None);
    }

    #[test]
    fn truncated_and_corrupt_inputs_are_safe() {
        let valid = build_synthetic_v4_unit();
        // Every strict prefix of a valid v4 unit must fail cleanly without panicking.
        for cut in 0..valid.len() {
            let res = DwarfLineTable::parse(&valid[..cut]);
            assert!(
                res.is_err(),
                "expected error for truncated prefix of length {}",
                cut
            );
        }

        // Unsupported version (e.g. version 99)
        let mut bad_ver = valid.clone();
        bad_ver[4] = 99;
        bad_ver[5] = 0;
        assert_eq!(
            DwarfLineTable::parse(&bad_ver),
            Err(DwarfError::UnsupportedVersion(99))
        );

        // Invalid extended opcode length 0
        let mut zero_ext = vec![0u8; 4];
        let mut body = Vec::new();
        body.extend_from_slice(&4u16.to_le_bytes());
        body.extend_from_slice(&19u32.to_le_bytes()); // header_len
        body.extend_from_slice(&[1, 1, 1, (-5i8) as u8, 14, 13]);
        body.extend_from_slice(&[0, 1, 1, 1, 1, 0, 0, 0, 1, 0, 0, 1]);
        body.push(0); // empty dirs
        body.push(0); // empty files
        // Adjust header_len accurately: 6 + 12 + 2 = 20
        body[2..6].copy_from_slice(&20u32.to_le_bytes());
        body.push(0); // extended opcode marker
        body.push(0); // illegal length 0
        zero_ext[0..4].copy_from_slice(&(body.len() as u32).to_le_bytes());
        zero_ext.extend_from_slice(&body);
        assert_eq!(
            DwarfLineTable::parse(&zero_ext),
            Err(DwarfError::InvalidExtendedOpcode)
        );
    }
}
