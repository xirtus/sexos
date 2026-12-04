// SPDX-License-Identifier: GPL-3.0-only
//! Structured Kernel & Userspace Crash Dump Analyzer for Spindle.
//!
//! Designed for `#![no_std]` + `alloc` targets with `#![forbid(unsafe_code)]`
//! and zero external dependencies:
//! - Deterministic `SXCD` v1 binary codec with IEEE CRC-32 integrity checking
//!   and strict bounds enforcement.
//! - Accurate x86_64 fault classification (NullPointerDeref,
//!   PkuProtectionKeyViolation, StackGuardOverflow, NxExecutionFault,
//!   WriteToReadOnly, DivideByZero, GeneralProtection, KernelPanic).
//! - Bounded x86_64 frame-pointer stack unwinding (`MAX_FRAMES = 64`) with
//!   alignment, monotonicity, and cycle guards, plus module symbol resolution.
//! - Privacy-sanitized crash report generator (`sanitize_crash_report`) that
//!   strips raw stack memory bytes and redacts user home paths and
//!   bearer/token credentials while preserving fault classification and
//!   symbolized backtraces.

#![forbid(unsafe_code)]

extern crate alloc;

use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt::Write;

/// `SXCD` binary container magic bytes ("SexOS Crash Dump").
pub const SXCD_MAGIC: [u8; 4] = *b"SXCD";

/// Current `SXCD` binary format version.
pub const SXCD_VERSION: u16 = 1;

/// Maximum number of stack frames recorded or unwound per crash dump.
pub const MAX_FRAMES: usize = 64;

/// Maximum length in bytes for an organ name.
pub const MAX_ORGAN_NAME_LEN: usize = 128;

/// Maximum length in bytes for a diagnostic note.
pub const MAX_DIAGNOSTIC_NOTE_LEN: usize = 2048;

/// Maximum number of module symbol entries in a crash dump's symbol table.
pub const MAX_SYMBOLS: usize = 1024;

/// Maximum length in bytes for a module or symbol name.
pub const MAX_SYMBOL_NAME_LEN: usize = 256;

/// Maximum number of raw stack bytes stored in an unsanitized crash dump.
pub const MAX_RAW_STACK_BYTES: usize = 4096;

/// Null-page upper bound: faulting addresses below `0x1000` indicate a null
/// pointer dereference.
pub const NULL_PAGE_LIMIT: u64 = 0x1000;

// ── x86_64 Exception Vectors ─────────────────────────────────────────────────
pub const VECTOR_DIVIDE_ERROR: u8 = 0;
pub const VECTOR_GENERAL_PROTECTION: u8 = 13;
pub const VECTOR_PAGE_FAULT: u8 = 14;
pub const VECTOR_KERNEL_PANIC: u8 = 0xFF;

// ── x86_64 Page-Fault Error Code Bits ────────────────────────────────────────
/// Bit 0 (P): 0 = non-present page, 1 = page-level protection violation.
pub const PF_ERR_PRESENT: u64 = 1 << 0;
/// Bit 1 (W/R): 0 = read access, 1 = write access.
pub const PF_ERR_WRITE: u64 = 1 << 1;
/// Bit 2 (U/S): 0 = supervisor mode, 1 = user mode.
pub const PF_ERR_USER: u64 = 1 << 2;
/// Bit 4 (I/D): 1 = instruction fetch fault (NX / execute-disable violation).
pub const PF_ERR_ID: u64 = 1 << 4;
/// Bit 5 (PK): 1 = protection-key (PKU) violation.
pub const PF_ERR_PK: u64 = 1 << 5;

/// Header flag indicating the crash originated in kernel mode (ring 0).
const FLAG_IS_KERNEL: u16 = 1 << 0;

/// Fixed header size before variable-length sections:
/// magic(4) + version(2) + flags(2) + vector(1) + reserved(3) +
/// pid(4) + pd_id(4) + timestamp_ns(8) + stack_guard_low(8) +
/// stack_guard_high(8) + registers(rip:8, rsp:8, rbp:8, cr2:8, error_code:8,
/// pkru:4, rflags:8 = 52) = 96 bytes.
const HEADER_FIXED_LEN: usize = 96;

/// Errors returned during `SXCD` encoding, decoding, or validation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CrashDumpError {
    /// Input buffer ended before the expected field could be read.
    UnexpectedEof,
    /// Magic header did not match `b"SXCD"`.
    InvalidMagic([u8; 4]),
    /// Format version is not supported by this decoder.
    UnsupportedVersion(u16),
    /// Reserved header bits or fields were non-zero.
    InvalidHeader(&'static str),
    /// CRC-32 checksum over the payload did not match the trailer.
    ChecksumMismatch { expected: u32, actual: u32 },
    /// Extra unconsumed bytes remained after decoding the trailer.
    TrailingBytes(usize),
    /// A UTF-8 string field contained invalid UTF-8 bytes.
    InvalidUtf8,
    /// A table count or field length exceeded configured safety limits.
    LimitExceeded(&'static str),
}

/// Architectural x86_64 register snapshot captured at the point of fault.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct X86_64RegisterFrame {
    pub rip: u64,
    pub rsp: u64,
    pub rbp: u64,
    pub cr2: u64,
    pub error_code: u64,
    pub pkru: u32,
    pub rflags: u64,
}

/// High-level x86_64 fault classification derived from exception vector,
/// page-fault error code, `CR2`, `RSP`, and stack guard bounds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FaultClassification {
    /// Page fault at an address below `0x1000`.
    NullPointerDeref,
    /// Page fault with `error_code & (1 << 5) != 0` (PKU key violation).
    PkuProtectionKeyViolation,
    /// Page fault targeting the thread's stack guard region.
    StackGuardOverflow,
    /// Page fault with `error_code & (1 << 4) != 0` (NX instruction fetch).
    NxExecutionFault,
    /// Present-page write fault on a read-only mapping.
    WriteToReadOnly,
    /// Hardware `#DE` divide-by-zero exception (vector 0).
    DivideByZero,
    /// Hardware `#GP` general protection fault (vector 13).
    GeneralProtection,
    /// Explicit software-triggered kernel panic.
    KernelPanic,
    /// Unclassified hardware or software exception.
    UnknownFault { vector: u8, error_code: u64 },
}

impl FaultClassification {
    /// Returns a concise canonical label for console display and reports.
    pub fn as_str(&self) -> &'static str {
        match self {
            FaultClassification::NullPointerDeref => "NullPointerDeref",
            FaultClassification::PkuProtectionKeyViolation => "PkuProtectionKeyViolation",
            FaultClassification::StackGuardOverflow => "StackGuardOverflow",
            FaultClassification::NxExecutionFault => "NxExecutionFault",
            FaultClassification::WriteToReadOnly => "WriteToReadOnly",
            FaultClassification::DivideByZero => "DivideByZero",
            FaultClassification::GeneralProtection => "GeneralProtection",
            FaultClassification::KernelPanic => "KernelPanic",
            FaultClassification::UnknownFault { .. } => "UnknownFault",
        }
    }
}

/// A single frame in a bounded x86_64 frame-pointer stack trace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StackFrame {
    pub ip: u64,
    pub bp: u64,
    pub sp: u64,
    pub module_name: Option<String>,
    pub symbol_name: Option<String>,
    pub symbol_offset: u64,
}

impl StackFrame {
    /// Creates an unsymbolized stack frame from raw architectural pointers.
    pub fn raw(ip: u64, bp: u64, sp: u64) -> Self {
        Self {
            ip,
            bp,
            sp,
            module_name: None,
            symbol_name: None,
            symbol_offset: 0,
        }
    }
}

/// Entry in a crash dump's module symbol lookup table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModuleSymbol {
    pub module_name: String,
    pub symbol_name: String,
    pub base_addr: u64,
    pub size: u64,
}

impl ModuleSymbol {
    /// Returns `Some(offset)` if `addr` falls within `[base_addr, base_addr + size)`.
    pub fn contains(&self, addr: u64) -> Option<u64> {
        if self.size == 0 {
            return None;
        }
        let end = self.base_addr.saturating_add(self.size);
        if addr >= self.base_addr && addr < end {
            Some(addr - self.base_addr)
        } else {
            None
        }
    }
}

/// Structured kernel or userspace crash dump (`SXCD` v1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CrashDump {
    pub pid: u32,
    pub pd_id: u32,
    pub organ_name: String,
    pub is_kernel: bool,
    pub vector: u8,
    pub timestamp_ns: u64,
    pub stack_guard_low: u64,
    pub stack_guard_high: u64,
    pub registers: X86_64RegisterFrame,
    pub frames: Vec<StackFrame>,
    pub symbols: Vec<ModuleSymbol>,
    pub raw_stack_bytes: Vec<u8>,
    pub diagnostic_note: String,
}

/// Privacy-sanitized crash report safe for export or Spindle console display.
///
/// Raw stack memory bytes are never stored in this structure; user home paths
/// and bearer/token strings are redacted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SanitizedCrashReport {
    pub pid: u32,
    pub pd_id: u32,
    pub organ_name: String,
    pub is_kernel: bool,
    pub timestamp_ns: u64,
    pub fault: FaultClassification,
    pub registers: X86_64RegisterFrame,
    pub backtrace: Vec<StackFrame>,
    pub sanitized_note: String,
    pub raw_stack_bytes_stripped: usize,
    pub redactions_applied: usize,
}

impl CrashDump {
    /// Classifies the x86_64 fault captured in this crash dump.
    pub fn classify_fault(&self) -> FaultClassification {
        classify_x86_64_fault(
            self.vector,
            &self.registers,
            self.stack_guard_low,
            self.stack_guard_high,
        )
    }

    /// Resolves symbols for every frame in `self.frames` using `self.symbols`.
    pub fn symbolize_frames(&mut self) {
        for frame in &mut self.frames {
            if let Some((sym, offset)) = resolve_symbol(&self.symbols, frame.ip) {
                frame.module_name = Some(sym.module_name.clone());
                frame.symbol_name = Some(sym.symbol_name.clone());
                frame.symbol_offset = offset;
            }
        }
    }

    /// Encodes this crash dump into the deterministic `SXCD` v1 binary format.
    pub fn encode(&self) -> Result<Vec<u8>, CrashDumpError> {
        if self.organ_name.len() > MAX_ORGAN_NAME_LEN {
            return Err(CrashDumpError::LimitExceeded("organ_name"));
        }
        if self.diagnostic_note.len() > MAX_DIAGNOSTIC_NOTE_LEN {
            return Err(CrashDumpError::LimitExceeded("diagnostic_note"));
        }
        if self.frames.len() > MAX_FRAMES {
            return Err(CrashDumpError::LimitExceeded("frames"));
        }
        if self.symbols.len() > MAX_SYMBOLS {
            return Err(CrashDumpError::LimitExceeded("symbols"));
        }
        if self.raw_stack_bytes.len() > MAX_RAW_STACK_BYTES {
            return Err(CrashDumpError::LimitExceeded("raw_stack_bytes"));
        }

        let mut out = Vec::with_capacity(HEADER_FIXED_LEN + 256);

        // Fixed header (96 bytes)
        out.extend_from_slice(&SXCD_MAGIC);
        out.extend_from_slice(&SXCD_VERSION.to_le_bytes());
        let flags: u16 = if self.is_kernel { FLAG_IS_KERNEL } else { 0 };
        out.extend_from_slice(&flags.to_le_bytes());
        out.push(self.vector);
        out.extend_from_slice(&[0u8; 3]); // reserved
        out.extend_from_slice(&self.pid.to_le_bytes());
        out.extend_from_slice(&self.pd_id.to_le_bytes());
        out.extend_from_slice(&self.timestamp_ns.to_le_bytes());
        out.extend_from_slice(&self.stack_guard_low.to_le_bytes());
        out.extend_from_slice(&self.stack_guard_high.to_le_bytes());

        // X86_64RegisterFrame (52 bytes)
        out.extend_from_slice(&self.registers.rip.to_le_bytes());
        out.extend_from_slice(&self.registers.rsp.to_le_bytes());
        out.extend_from_slice(&self.registers.rbp.to_le_bytes());
        out.extend_from_slice(&self.registers.cr2.to_le_bytes());
        out.extend_from_slice(&self.registers.error_code.to_le_bytes());
        out.extend_from_slice(&self.registers.pkru.to_le_bytes());
        out.extend_from_slice(&self.registers.rflags.to_le_bytes());

        // Organ name & diagnostic note
        write_str(&mut out, &self.organ_name, MAX_ORGAN_NAME_LEN, "organ_name")?;
        write_str(
            &mut out,
            &self.diagnostic_note,
            MAX_DIAGNOSTIC_NOTE_LEN,
            "diagnostic_note",
        )?;

        // Bounded stack frames
        out.extend_from_slice(&(self.frames.len() as u16).to_le_bytes());
        for frame in &self.frames {
            out.extend_from_slice(&frame.ip.to_le_bytes());
            out.extend_from_slice(&frame.bp.to_le_bytes());
            out.extend_from_slice(&frame.sp.to_le_bytes());
            write_opt_str(
                &mut out,
                frame.module_name.as_deref(),
                MAX_SYMBOL_NAME_LEN,
                "frame.module_name",
            )?;
            write_opt_str(
                &mut out,
                frame.symbol_name.as_deref(),
                MAX_SYMBOL_NAME_LEN,
                "frame.symbol_name",
            )?;
            out.extend_from_slice(&frame.symbol_offset.to_le_bytes());
        }

        // Module symbol table
        out.extend_from_slice(&(self.symbols.len() as u16).to_le_bytes());
        for sym in &self.symbols {
            write_str(
                &mut out,
                &sym.module_name,
                MAX_SYMBOL_NAME_LEN,
                "symbol.module_name",
            )?;
            write_str(
                &mut out,
                &sym.symbol_name,
                MAX_SYMBOL_NAME_LEN,
                "symbol.symbol_name",
            )?;
            out.extend_from_slice(&sym.base_addr.to_le_bytes());
            out.extend_from_slice(&sym.size.to_le_bytes());
        }

        // Raw stack bytes
        out.extend_from_slice(&(self.raw_stack_bytes.len() as u32).to_le_bytes());
        out.extend_from_slice(&self.raw_stack_bytes);

        // Trailing IEEE CRC-32 over all preceding bytes
        let checksum = crc32_ieee(&out);
        out.extend_from_slice(&checksum.to_le_bytes());

        Ok(out)
    }

    /// Decodes a crash dump from the `SXCD` v1 binary format, verifying
    /// magic, version, bounds, UTF-8 validity, and CRC-32 integrity.
    pub fn decode(data: &[u8]) -> Result<Self, CrashDumpError> {
        if data.len() < HEADER_FIXED_LEN + 4 {
            return Err(CrashDumpError::UnexpectedEof);
        }

        let payload_len = data.len() - 4;
        let expected_crc = u32::from_le_bytes([
            data[payload_len],
            data[payload_len + 1],
            data[payload_len + 2],
            data[payload_len + 3],
        ]);
        let payload = &data[..payload_len];

        let mut cursor = Cursor::new(payload);
        let magic = cursor.read_array::<4>()?;
        if magic != SXCD_MAGIC {
            return Err(CrashDumpError::InvalidMagic(magic));
        }

        let version = cursor.read_u16()?;
        if version != SXCD_VERSION {
            return Err(CrashDumpError::UnsupportedVersion(version));
        }

        let actual_crc = crc32_ieee(payload);
        if actual_crc != expected_crc {
            return Err(CrashDumpError::ChecksumMismatch {
                expected: expected_crc,
                actual: actual_crc,
            });
        }

        let flags = cursor.read_u16()?;
        if flags & !FLAG_IS_KERNEL != 0 {
            return Err(CrashDumpError::InvalidHeader("unknown flags"));
        }
        let is_kernel = (flags & FLAG_IS_KERNEL) != 0;

        let vector = cursor.read_u8()?;
        let reserved = cursor.read_array::<3>()?;
        if reserved != [0u8; 3] {
            return Err(CrashDumpError::InvalidHeader("non-zero reserved bytes"));
        }

        let pid = cursor.read_u32()?;
        let pd_id = cursor.read_u32()?;
        let timestamp_ns = cursor.read_u64()?;
        let stack_guard_low = cursor.read_u64()?;
        let stack_guard_high = cursor.read_u64()?;

        let registers = X86_64RegisterFrame {
            rip: cursor.read_u64()?,
            rsp: cursor.read_u64()?,
            rbp: cursor.read_u64()?,
            cr2: cursor.read_u64()?,
            error_code: cursor.read_u64()?,
            pkru: cursor.read_u32()?,
            rflags: cursor.read_u64()?,
        };

        let organ_name = cursor.read_str(MAX_ORGAN_NAME_LEN, "organ_name")?;
        let diagnostic_note = cursor.read_str(MAX_DIAGNOSTIC_NOTE_LEN, "diagnostic_note")?;

        let frame_count = cursor.read_u16()? as usize;
        if frame_count > MAX_FRAMES {
            return Err(CrashDumpError::LimitExceeded("frames"));
        }
        let mut frames = Vec::with_capacity(frame_count);
        for _ in 0..frame_count {
            let ip = cursor.read_u64()?;
            let bp = cursor.read_u64()?;
            let sp = cursor.read_u64()?;
            let module_name = cursor.read_opt_str(MAX_SYMBOL_NAME_LEN, "frame.module_name")?;
            let symbol_name = cursor.read_opt_str(MAX_SYMBOL_NAME_LEN, "frame.symbol_name")?;
            let symbol_offset = cursor.read_u64()?;
            frames.push(StackFrame {
                ip,
                bp,
                sp,
                module_name,
                symbol_name,
                symbol_offset,
            });
        }

        let symbol_count = cursor.read_u16()? as usize;
        if symbol_count > MAX_SYMBOLS {
            return Err(CrashDumpError::LimitExceeded("symbols"));
        }
        let mut symbols = Vec::with_capacity(symbol_count);
        for _ in 0..symbol_count {
            let module_name = cursor.read_str(MAX_SYMBOL_NAME_LEN, "symbol.module_name")?;
            let symbol_name = cursor.read_str(MAX_SYMBOL_NAME_LEN, "symbol.symbol_name")?;
            let base_addr = cursor.read_u64()?;
            let size = cursor.read_u64()?;
            symbols.push(ModuleSymbol {
                module_name,
                symbol_name,
                base_addr,
                size,
            });
        }

        let raw_stack_len = cursor.read_u32()? as usize;
        if raw_stack_len > MAX_RAW_STACK_BYTES {
            return Err(CrashDumpError::LimitExceeded("raw_stack_bytes"));
        }
        let raw_stack_bytes = cursor.read_bytes(raw_stack_len)?.to_vec();

        if cursor.remaining() != 0 {
            return Err(CrashDumpError::TrailingBytes(cursor.remaining()));
        }

        Ok(Self {
            pid,
            pd_id,
            organ_name,
            is_kernel,
            vector,
            timestamp_ns,
            stack_guard_low,
            stack_guard_high,
            registers,
            frames,
            symbols,
            raw_stack_bytes,
            diagnostic_note,
        })
    }
}

/// Classifies an x86_64 fault from its exception vector, register frame,
/// and optional stack guard bounds `[stack_guard_low, stack_guard_high)`.
pub fn classify_x86_64_fault(
    vector: u8,
    regs: &X86_64RegisterFrame,
    stack_guard_low: u64,
    stack_guard_high: u64,
) -> FaultClassification {
    match vector {
        VECTOR_KERNEL_PANIC => FaultClassification::KernelPanic,
        VECTOR_DIVIDE_ERROR => FaultClassification::DivideByZero,
        VECTOR_GENERAL_PROTECTION => FaultClassification::GeneralProtection,
        VECTOR_PAGE_FAULT => {
            if regs.error_code & PF_ERR_PK != 0 {
                return FaultClassification::PkuProtectionKeyViolation;
            }
            if regs.error_code & PF_ERR_ID != 0 {
                return FaultClassification::NxExecutionFault;
            }
            if stack_guard_low < stack_guard_high {
                let cr2_in_guard =
                    regs.cr2 >= stack_guard_low && regs.cr2 < stack_guard_high;
                let rsp_in_guard =
                    regs.rsp >= stack_guard_low && regs.rsp < stack_guard_high;
                if cr2_in_guard || rsp_in_guard {
                    return FaultClassification::StackGuardOverflow;
                }
            }
            if regs.cr2 < NULL_PAGE_LIMIT {
                return FaultClassification::NullPointerDeref;
            }
            if (regs.error_code & PF_ERR_PRESENT != 0) && (regs.error_code & PF_ERR_WRITE != 0) {
                return FaultClassification::WriteToReadOnly;
            }
            FaultClassification::UnknownFault {
                vector,
                error_code: regs.error_code,
            }
        }
        _ => FaultClassification::UnknownFault {
            vector,
            error_code: regs.error_code,
        },
    }
}

/// Resolves an instruction pointer against a module symbol table, returning
/// the best matching symbol and byte offset within that symbol.
pub fn resolve_symbol<'a>(
    symbols: &'a [ModuleSymbol],
    addr: u64,
) -> Option<(&'a ModuleSymbol, u64)> {
    let mut best: Option<(&'a ModuleSymbol, u64)> = None;
    for sym in symbols {
        if let Some(offset) = sym.contains(addr) {
            match best {
                None => best = Some((sym, offset)),
                Some((prev_sym, prev_offset)) => {
                    if offset < prev_offset || (offset == prev_offset && sym.size < prev_sym.size) {
                        best = Some((sym, offset));
                    }
                }
            }
        }
    }
    best
}

/// Performs a bounded x86_64 frame-pointer stack unwind up to `MAX_FRAMES` (64).
///
/// The `read_u64` callback reads an 8-byte little-endian word from the target
/// address space. Unwinding terminates cleanly on null, unaligned,
/// non-monotonic (cyclic), or unreadable frame pointers.
pub fn walk_frame_pointers<F>(
    initial_rip: u64,
    initial_rbp: u64,
    initial_rsp: u64,
    mut read_u64: F,
) -> Vec<StackFrame>
where
    F: FnMut(u64) -> Option<u64>,
{
    let mut frames = Vec::new();
    frames.push(StackFrame::raw(initial_rip, initial_rbp, initial_rsp));

    let mut cur_rbp = initial_rbp;
    while frames.len() < MAX_FRAMES {
        if cur_rbp == 0 || (cur_rbp & 0x7) != 0 {
            break;
        }
        let saved_rbp = match read_u64(cur_rbp) {
            Some(v) => v,
            None => break,
        };
        let saved_rip_addr = match cur_rbp.checked_add(8) {
            Some(a) => a,
            None => break,
        };
        let saved_rip = match read_u64(saved_rip_addr) {
            Some(v) if v != 0 => v,
            _ => break,
        };
        let caller_sp = cur_rbp.saturating_add(16);
        frames.push(StackFrame::raw(saved_rip, saved_rbp, caller_sp));

        // Require strictly increasing frame pointer to prevent cycles.
        if saved_rbp <= cur_rbp {
            break;
        }
        cur_rbp = saved_rbp;
    }

    frames
}

/// Emits a privacy-sanitized crash report from a raw `CrashDump`:
/// - Strips all raw stack memory bytes (`raw_stack_bytes`).
/// - Redacts user home paths (`/home/<user>/...` -> `/home/<REDACTED>/...`,
///   `/Users/<user>/...` -> `/Users/<REDACTED>/...`).
/// - Redacts bearer/basic authorization values, key=value token/secret pairs,
///   JWTs, and prefixed API tokens.
/// - Preserves fault classification, architectural register frame, and
///   symbolized stack backtrace.
pub fn sanitize_crash_report(dump: &CrashDump) -> SanitizedCrashReport {
    let fault = dump.classify_fault();
    let mut redactions_applied = 0usize;

    let (organ_name, organ_redactions) = sanitize_text(&dump.organ_name);
    redactions_applied += organ_redactions;

    let (sanitized_note, note_redactions) = sanitize_text(&dump.diagnostic_note);
    redactions_applied += note_redactions;

    let frame_limit = dump.frames.len().min(MAX_FRAMES);
    let mut backtrace = Vec::with_capacity(frame_limit);
    for frame in dump.frames.iter().take(frame_limit) {
        let mut resolved = frame.clone();
        if resolved.symbol_name.is_none() {
            if let Some((sym, offset)) = resolve_symbol(&dump.symbols, resolved.ip) {
                resolved.module_name = Some(sym.module_name.clone());
                resolved.symbol_name = Some(sym.symbol_name.clone());
                resolved.symbol_offset = offset;
            }
        }
        if let Some(ref module) = resolved.module_name {
            let (clean, n) = sanitize_text(module);
            resolved.module_name = Some(clean);
            redactions_applied += n;
        }
        if let Some(ref sym) = resolved.symbol_name {
            let (clean, n) = sanitize_text(sym);
            resolved.symbol_name = Some(clean);
            redactions_applied += n;
        }
        backtrace.push(resolved);
    }

    SanitizedCrashReport {
        pid: dump.pid,
        pd_id: dump.pd_id,
        organ_name,
        is_kernel: dump.is_kernel,
        timestamp_ns: dump.timestamp_ns,
        fault,
        registers: dump.registers.clone(),
        backtrace,
        sanitized_note,
        raw_stack_bytes_stripped: dump.raw_stack_bytes.len(),
        redactions_applied,
    }
}

impl SanitizedCrashReport {
    /// Renders a deterministic, human-readable summary for Spindle's console.
    pub fn format_report(&self) -> String {
        let mut out = String::new();
        let domain = if self.is_kernel { "kernel" } else { "userspace" };
        let _ = writeln!(
            out,
            "SexOS Crash Report [{}] organ={} pid={} pd={}",
            domain, self.organ_name, self.pid, self.pd_id
        );
        let _ = writeln!(out, "Fault: {}", self.fault.as_str());
        let _ = writeln!(
            out,
            "Regs: RIP={:#018x} RSP={:#018x} RBP={:#018x} CR2={:#018x} ERR={:#x} PKRU={:#010x} RFLAGS={:#x}",
            self.registers.rip,
            self.registers.rsp,
            self.registers.rbp,
            self.registers.cr2,
            self.registers.error_code,
            self.registers.pkru,
            self.registers.rflags
        );
        if !self.sanitized_note.is_empty() {
            let _ = writeln!(out, "Note: {}", self.sanitized_note);
        }
        let _ = writeln!(out, "Backtrace ({} frames):", self.backtrace.len());
        for (idx, frame) in self.backtrace.iter().enumerate() {
            match (&frame.module_name, &frame.symbol_name) {
                (Some(m), Some(s)) => {
                    let _ = writeln!(
                        out,
                        "  #{:02} {:#018x} {}!{}+{:#x}",
                        idx, frame.ip, m, s, frame.symbol_offset
                    );
                }
                (None, Some(s)) => {
                    let _ = writeln!(
                        out,
                        "  #{:02} {:#018x} {}+{:#x}",
                        idx, frame.ip, s, frame.symbol_offset
                    );
                }
                _ => {
                    let _ = writeln!(out, "  #{:02} {:#018x} <unknown>", idx, frame.ip);
                }
            }
        }
        let _ = writeln!(
            out,
            "Privacy: stripped {} raw stack bytes, {} text redactions",
            self.raw_stack_bytes_stripped, self.redactions_applied
        );
        out
    }
}

/// Redacts sensitive home directory paths and bearer/token credentials from
/// free-form text, returning `(sanitized_text, redaction_count)`.
pub fn sanitize_text(input: &str) -> (String, usize) {
    let (step1, path_count) = redact_home_paths(input);
    let (step2, auth_count) = redact_auth_schemes(&step1);
    let (step3, kv_count) = redact_kv_secrets(&step2);
    let (step4, tok_count) = redact_standalone_tokens(&step3);
    (step4, path_count + auth_count + kv_count + tok_count)
}

fn redact_home_paths(input: &str) -> (String, usize) {
    const PREFIXES: [&str; 2] = ["/home/", "/Users/"];
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    let mut count = 0usize;

    while i < bytes.len() {
        let mut matched_prefix: Option<&str> = None;
        for prefix in PREFIXES {
            if input[i..].starts_with(prefix) {
                matched_prefix = Some(prefix);
                break;
            }
        }

        if let Some(prefix) = matched_prefix {
            out.push_str(prefix);
            i += prefix.len();
            let user_start = i;
            while i < bytes.len() && !is_path_segment_delim(bytes[i]) {
                i += 1;
            }
            let user_seg = &input[user_start..i];
            if user_seg.is_empty() || user_seg == "<REDACTED>" {
                out.push_str(user_seg);
            } else {
                out.push_str("<REDACTED>");
                count += 1;
            }
        } else {
            let ch = input[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }

    (out, count)
}

fn redact_auth_schemes(input: &str) -> (String, usize) {
    const SCHEMES: [&str; 2] = ["bearer ", "basic "];
    let lower = input.to_ascii_lowercase();
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    let mut count = 0usize;

    while i < bytes.len() {
        let mut matched_len: Option<usize> = None;
        for scheme in SCHEMES {
            if lower[i..].starts_with(scheme) {
                let at_boundary = i == 0 || !is_word_byte(bytes[i - 1]);
                if at_boundary {
                    matched_len = Some(scheme.len());
                    break;
                }
            }
        }

        if let Some(slen) = matched_len {
            out.push_str(&input[i..i + slen]);
            i += slen;
            while i < bytes.len() && bytes[i] == b' ' {
                out.push(' ');
                i += 1;
            }
            let tok_start = i;
            while i < bytes.len() && !is_token_delim(bytes[i]) {
                i += 1;
            }
            let tok = &input[tok_start..i];
            if tok.is_empty() || tok == "<REDACTED>" {
                out.push_str(tok);
            } else {
                out.push_str("<REDACTED>");
                count += 1;
            }
        } else {
            let ch = input[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }

    (out, count)
}

fn redact_kv_secrets(input: &str) -> (String, usize) {
    const KEYS: [&str; 9] = [
        "access_token=",
        "refresh_token=",
        "session_token=",
        "auth_token=",
        "token=",
        "api_key=",
        "apikey=",
        "secret=",
        "password=",
    ];
    let lower = input.to_ascii_lowercase();
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    let mut count = 0usize;

    while i < bytes.len() {
        let mut matched_len: Option<usize> = None;
        for key in KEYS {
            if lower[i..].starts_with(key) {
                let at_boundary = i == 0 || !is_word_byte(bytes[i - 1]);
                if at_boundary {
                    matched_len = Some(key.len());
                    break;
                }
            }
        }

        if let Some(klen) = matched_len {
            out.push_str(&input[i..i + klen]);
            i += klen;
            let val_start = i;
            while i < bytes.len() && !is_token_delim(bytes[i]) {
                i += 1;
            }
            let val = &input[val_start..i];
            if val.is_empty() || val == "<REDACTED>" {
                out.push_str(val);
            } else {
                out.push_str("<REDACTED>");
                count += 1;
            }
        } else {
            let ch = input[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }

    (out, count)
}

fn redact_standalone_tokens(input: &str) -> (String, usize) {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    let mut count = 0usize;

    while i < bytes.len() {
        if !is_token_delim(bytes[i]) {
            let start = i;
            while i < bytes.len() && !is_token_delim(bytes[i]) {
                i += 1;
            }
            let word = &input[start..i];
            if looks_like_secret_token(word) {
                out.push_str("<REDACTED_TOKEN>");
                count += 1;
            } else if let Some(sep) = word.find(|c| c == '=' || c == ':') {
                let rhs = &word[sep + 1..];
                if looks_like_secret_token(rhs) {
                    out.push_str(&word[..=sep]);
                    out.push_str("<REDACTED_TOKEN>");
                    count += 1;
                } else {
                    out.push_str(word);
                }
            } else {
                out.push_str(word);
            }
        } else {
            let ch = input[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }

    (out, count)
}

fn looks_like_secret_token(word: &str) -> bool {
    // JWT: three dot-separated base64url segments starting with "eyJ"
    if word.starts_with("eyJ") && word.len() >= 20 {
        let mut parts = word.split('.');
        if let (Some(p1), Some(p2), Some(p3), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        {
            if !p1.is_empty()
                && !p2.is_empty()
                && !p3.is_empty()
                && p1.bytes().all(is_b64url)
                && p2.bytes().all(is_b64url)
                && p3.bytes().all(is_b64url)
            {
                return true;
            }
        }
    }

    // Known secret token prefixes (SexOS / GitHub / API keys)
    const TOKEN_PREFIXES: [&str; 4] = ["sx_tok_", "ghp_", "gho_", "sk-"];
    for prefix in TOKEN_PREFIXES {
        if word.starts_with(prefix) && word.len() >= prefix.len() + 8 {
            return true;
        }
    }

    false
}

fn is_path_segment_delim(b: u8) -> bool {
    matches!(
        b,
        b'/' | b'\\' | b' ' | b'\t' | b'\r' | b'\n' | b'"' | b'\'' | b',' | b';' | b')' | b']' | b':'
    )
}

fn is_token_delim(b: u8) -> bool {
    matches!(
        b,
        b' ' | b'\t' | b'\r' | b'\n' | b'"' | b'\'' | b',' | b';' | b'&' | b')' | b']' | b'}'
    )
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn is_b64url(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'='
}

// ── Binary Codec Helpers ─────────────────────────────────────────────────────

fn write_str(
    out: &mut Vec<u8>,
    s: &str,
    max_len: usize,
    field: &'static str,
) -> Result<(), CrashDumpError> {
    if s.len() > max_len || s.len() > u16::MAX as usize {
        return Err(CrashDumpError::LimitExceeded(field));
    }
    out.extend_from_slice(&(s.len() as u16).to_le_bytes());
    out.extend_from_slice(s.as_bytes());
    Ok(())
}

fn write_opt_str(
    out: &mut Vec<u8>,
    s: Option<&str>,
    max_len: usize,
    field: &'static str,
) -> Result<(), CrashDumpError> {
    match s {
        None => {
            out.push(0);
            Ok(())
        }
        Some(val) => {
            out.push(1);
            write_str(out, val, max_len, field)
        }
    }
}

struct Cursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    fn read_bytes(&mut self, len: usize) -> Result<&'a [u8], CrashDumpError> {
        let end = self
            .pos
            .checked_add(len)
            .ok_or(CrashDumpError::UnexpectedEof)?;
        if end > self.data.len() {
            return Err(CrashDumpError::UnexpectedEof);
        }
        let slice = &self.data[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn read_array<const N: usize>(&mut self) -> Result<[u8; N], CrashDumpError> {
        let slice = self.read_bytes(N)?;
        let mut arr = [0u8; N];
        arr.copy_from_slice(slice);
        Ok(arr)
    }

    fn read_u8(&mut self) -> Result<u8, CrashDumpError> {
        Ok(self.read_array::<1>()?[0])
    }

    fn read_u16(&mut self) -> Result<u16, CrashDumpError> {
        Ok(u16::from_le_bytes(self.read_array::<2>()?))
    }

    fn read_u32(&mut self) -> Result<u32, CrashDumpError> {
        Ok(u32::from_le_bytes(self.read_array::<4>()?))
    }

    fn read_u64(&mut self) -> Result<u64, CrashDumpError> {
        Ok(u64::from_le_bytes(self.read_array::<8>()?))
    }

    fn read_str(&mut self, max_len: usize, field: &'static str) -> Result<String, CrashDumpError> {
        let len = self.read_u16()? as usize;
        if len > max_len {
            return Err(CrashDumpError::LimitExceeded(field));
        }
        let bytes = self.read_bytes(len)?;
        let s = core::str::from_utf8(bytes).map_err(|_| CrashDumpError::InvalidUtf8)?;
        Ok(s.to_string())
    }

    fn read_opt_str(
        &mut self,
        max_len: usize,
        field: &'static str,
    ) -> Result<Option<String>, CrashDumpError> {
        match self.read_u8()? {
            0 => Ok(None),
            1 => Ok(Some(self.read_str(max_len, field)?)),
            _ => Err(CrashDumpError::InvalidHeader("invalid option tag")),
        }
    }
}

/// Pure-Rust IEEE 802.3 CRC-32 (polynomial `0xEDB88320`).
fn crc32_ieee(bytes: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &b in bytes {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

// ── Unit Tests ───────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::collections::BTreeMap;
    use alloc::vec;

    fn sample_crash_dump() -> CrashDump {
        CrashDump {
            pid: 42,
            pd_id: 7,
            organ_name: "sexdisplay".to_string(),
            is_kernel: false,
            vector: VECTOR_PAGE_FAULT,
            timestamp_ns: 1_700_000_123_456,
            stack_guard_low: 0x0000_7FFF_FF00_0000,
            stack_guard_high: 0x0000_7FFF_FF00_4000,
            registers: X86_64RegisterFrame {
                rip: 0x0040_1234,
                rsp: 0x0000_7FFF_FF01_0000,
                rbp: 0x0000_7FFF_FF01_0040,
                cr2: 0x0000_0000_0000_0018,
                error_code: PF_ERR_USER,
                pkru: 0x5555_5550,
                rflags: 0x0000_0246,
            },
            frames: vec![
                StackFrame::raw(0x0040_1234, 0x0000_7FFF_FF01_0040, 0x0000_7FFF_FF01_0000),
                StackFrame::raw(0x0040_2010, 0x0000_7FFF_FF01_0080, 0x0000_7FFF_FF01_0050),
            ],
            symbols: vec![
                ModuleSymbol {
                    module_name: "sexdisplay".to_string(),
                    symbol_name: "compositor::blit_surface".to_string(),
                    base_addr: 0x0040_1200,
                    size: 0x100,
                },
                ModuleSymbol {
                    module_name: "sexdisplay".to_string(),
                    symbol_name: "compositor::render_frame".to_string(),
                    base_addr: 0x0040_2000,
                    size: 0x200,
                },
            ],
            raw_stack_bytes: vec![0xDE, 0xAD, 0xBE, 0xEF, 0x41, 0x42, 0x43, 0x44],
            diagnostic_note: "fault while reading /home/alice/secrets.txt with Bearer eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0In0.sig123456789".to_string(),
        }
    }

    #[test]
    fn sxcd_v1_encode_decode_roundtrip() {
        let original = sample_crash_dump();
        let encoded = original.encode().expect("encode should succeed");
        assert_eq!(&encoded[0..4], b"SXCD");
        assert_eq!(u16::from_le_bytes([encoded[4], encoded[5]]), SXCD_VERSION);

        let decoded = CrashDump::decode(&encoded).expect("decode should succeed");
        assert_eq!(decoded, original);
    }

    #[test]
    fn reject_malformed_truncated_and_corrupted_dumps() {
        let valid = sample_crash_dump().encode().unwrap();

        // Truncated header
        assert_eq!(
            CrashDump::decode(&valid[..12]),
            Err(CrashDumpError::UnexpectedEof)
        );

        // Truncated mid-payload (still >= HEADER_FIXED_LEN + 4)
        assert!(matches!(
            CrashDump::decode(&valid[..valid.len() - 10]),
            Err(CrashDumpError::ChecksumMismatch { .. }) | Err(CrashDumpError::UnexpectedEof)
        ));

        // Bad magic
        let mut bad_magic = valid.clone();
        bad_magic[0..4].copy_from_slice(b"NOPE");
        assert_eq!(
            CrashDump::decode(&bad_magic),
            Err(CrashDumpError::InvalidMagic(*b"NOPE"))
        );

        // Unsupported version
        let mut bad_ver = valid.clone();
        bad_ver[4..6].copy_from_slice(&99u16.to_le_bytes());
        assert_eq!(
            CrashDump::decode(&bad_ver),
            Err(CrashDumpError::UnsupportedVersion(99))
        );

        // Bitflip in payload -> CRC mismatch
        let mut flipped = valid.clone();
        flipped[20] ^= 0x01;
        assert!(matches!(
            CrashDump::decode(&flipped),
            Err(CrashDumpError::ChecksumMismatch { .. })
        ));

        // Trailing garbage bytes with recomputed CRC
        let mut trailing = valid[..valid.len() - 4].to_vec();
        trailing.extend_from_slice(&[0xAA, 0xBB]);
        let crc = crc32_ieee(&trailing);
        trailing.extend_from_slice(&crc.to_le_bytes());
        assert_eq!(
            CrashDump::decode(&trailing),
            Err(CrashDumpError::TrailingBytes(2))
        );
    }

    #[test]
    fn classify_pku_nx_null_deref_faults() {
        let guard_lo = 0x7FFF_0000;
        let guard_hi = 0x7FFF_4000;

        // PKU protection key violation (bit 5)
        let pku_regs = X86_64RegisterFrame {
            cr2: 0x0000_1234_5678,
            error_code: PF_ERR_PRESENT | PF_ERR_USER | PF_ERR_PK,
            pkru: 0x0000_000C,
            ..Default::default()
        };
        assert_eq!(
            classify_x86_64_fault(VECTOR_PAGE_FAULT, &pku_regs, guard_lo, guard_hi),
            FaultClassification::PkuProtectionKeyViolation
        );

        // NX execution fault (bit 4)
        let nx_regs = X86_64RegisterFrame {
            cr2: 0x0000_2000_1000,
            error_code: PF_ERR_PRESENT | PF_ERR_USER | PF_ERR_ID,
            ..Default::default()
        };
        assert_eq!(
            classify_x86_64_fault(VECTOR_PAGE_FAULT, &nx_regs, guard_lo, guard_hi),
            FaultClassification::NxExecutionFault
        );

        // Null pointer dereference (cr2 < 0x1000)
        let null_regs = X86_64RegisterFrame {
            cr2: 0x0000_0000_0000_0040,
            error_code: PF_ERR_USER,
            ..Default::default()
        };
        assert_eq!(
            classify_x86_64_fault(VECTOR_PAGE_FAULT, &null_regs, guard_lo, guard_hi),
            FaultClassification::NullPointerDeref
        );
    }

    #[test]
    fn classify_stack_guard_readonly_div0_gp_and_panic() {
        let guard_lo = 0x7FFF_0000;
        let guard_hi = 0x7FFF_4000;

        // Stack guard overflow
        let guard_regs = X86_64RegisterFrame {
            cr2: 0x7FFF_3FF8,
            rsp: 0x7FFF_3FF8,
            error_code: PF_ERR_WRITE | PF_ERR_USER,
            ..Default::default()
        };
        assert_eq!(
            classify_x86_64_fault(VECTOR_PAGE_FAULT, &guard_regs, guard_lo, guard_hi),
            FaultClassification::StackGuardOverflow
        );

        // Write to read-only present page
        let ro_regs = X86_64RegisterFrame {
            cr2: 0x0040_0010,
            error_code: PF_ERR_PRESENT | PF_ERR_WRITE | PF_ERR_USER,
            ..Default::default()
        };
        assert_eq!(
            classify_x86_64_fault(VECTOR_PAGE_FAULT, &ro_regs, guard_lo, guard_hi),
            FaultClassification::WriteToReadOnly
        );

        // Divide by zero (#DE)
        assert_eq!(
            classify_x86_64_fault(VECTOR_DIVIDE_ERROR, &X86_64RegisterFrame::default(), 0, 0),
            FaultClassification::DivideByZero
        );

        // General protection (#GP)
        assert_eq!(
            classify_x86_64_fault(
                VECTOR_GENERAL_PROTECTION,
                &X86_64RegisterFrame::default(),
                0,
                0
            ),
            FaultClassification::GeneralProtection
        );

        // Kernel panic
        assert_eq!(
            classify_x86_64_fault(VECTOR_KERNEL_PANIC, &X86_64RegisterFrame::default(), 0, 0),
            FaultClassification::KernelPanic
        );
    }

    #[test]
    fn symbolized_stack_frame_resolution() {
        let mut dump = sample_crash_dump();
        dump.symbolize_frames();

        assert_eq!(dump.frames.len(), 2);
        assert_eq!(dump.frames[0].module_name.as_deref(), Some("sexdisplay"));
        assert_eq!(
            dump.frames[0].symbol_name.as_deref(),
            Some("compositor::blit_surface")
        );
        assert_eq!(dump.frames[0].symbol_offset, 0x34);

        assert_eq!(dump.frames[1].module_name.as_deref(), Some("sexdisplay"));
        assert_eq!(
            dump.frames[1].symbol_name.as_deref(),
            Some("compositor::render_frame")
        );
        assert_eq!(dump.frames[1].symbol_offset, 0x10);
    }

    #[test]
    fn bounded_frame_pointer_walker_handles_cycles_and_max_frames() {
        // Normal 3-frame chain: rbp0 -> rbp1 -> rbp2 -> 0
        let mut mem: BTreeMap<u64, u64> = BTreeMap::new();
        mem.insert(0x1000, 0x1040);
        mem.insert(0x1008, 0x40_1000);
        mem.insert(0x1040, 0x1080);
        mem.insert(0x1048, 0x40_2000);
        mem.insert(0x1080, 0);
        mem.insert(0x1088, 0x40_3000);

        let frames = walk_frame_pointers(0x40_0500, 0x1000, 0x0FE0, |addr| mem.get(&addr).copied());
        assert_eq!(frames.len(), 4);
        assert_eq!(frames[0].ip, 0x40_0500);
        assert_eq!(frames[1].ip, 0x40_1000);
        assert_eq!(frames[2].ip, 0x40_2000);
        assert_eq!(frames[3].ip, 0x40_3000);

        // Cycle protection (saved_rbp == cur_rbp)
        let mut cyclic: BTreeMap<u64, u64> = BTreeMap::new();
        cyclic.insert(0x2000, 0x2000);
        cyclic.insert(0x2008, 0x40_9999);
        let cyc_frames =
            walk_frame_pointers(0x40_0001, 0x2000, 0x1FF0, |addr| cyclic.get(&addr).copied());
        assert_eq!(cyc_frames.len(), 2);

        // Hard cap at MAX_FRAMES (64)
        let mut deep: BTreeMap<u64, u64> = BTreeMap::new();
        for i in 0..100u64 {
            let bp = 0x10_0000 + i * 0x20;
            deep.insert(bp, bp + 0x20);
            deep.insert(bp + 8, 0x50_0000 + i * 0x10);
        }
        let deep_frames = walk_frame_pointers(0x50_0000, 0x10_0000, 0x0F_FFE0, |addr| {
            deep.get(&addr).copied()
        });
        assert_eq!(deep_frames.len(), MAX_FRAMES);
    }

    #[test]
    fn privacy_sanitization_strips_stack_and_redacts_paths_and_tokens() {
        let dump = sample_crash_dump();
        let report = sanitize_crash_report(&dump);

        // Raw stack memory bytes were stripped
        assert_eq!(report.raw_stack_bytes_stripped, dump.raw_stack_bytes.len());
        assert_eq!(report.fault, FaultClassification::NullPointerDeref);

        // User home path and Bearer JWT were redacted
        assert!(report.sanitized_note.contains("/home/<REDACTED>/secrets.txt"));
        assert!(!report.sanitized_note.contains("alice"));
        assert!(report.sanitized_note.contains("Bearer <REDACTED>"));
        assert!(!report.sanitized_note.contains("eyJhbGci"));
        assert!(report.redactions_applied >= 2);

        // Symbolized backtrace is preserved
        assert_eq!(report.backtrace.len(), 2);
        assert_eq!(
            report.backtrace[0].symbol_name.as_deref(),
            Some("compositor::blit_surface")
        );

        let rendered = report.format_report();
        assert!(rendered.contains("NullPointerDeref"));
        assert!(rendered.contains("sexdisplay!compositor::blit_surface+0x34"));
        assert!(!rendered.contains("alice"));
        assert!(!rendered.contains("eyJhbGci"));
    }

    #[test]
    fn sanitize_text_redacts_kv_tokens_prefixed_keys_and_is_idempotent() {
        let raw = "opening /Users/bob/work/app.cfg url=https://api.sexos.local?access_token=abc123xyz&api_key=k999 key=sx_tok_deadbeef1234";
        let (clean, count) = sanitize_text(raw);
        assert!(clean.contains("/Users/<REDACTED>/work/app.cfg"));
        assert!(!clean.contains("bob"));
        assert!(clean.contains("access_token=<REDACTED>"));
        assert!(!clean.contains("abc123xyz"));
        assert!(clean.contains("api_key=<REDACTED>"));
        assert!(!clean.contains("k999"));
        assert!(clean.contains("<REDACTED_TOKEN>"));
        assert!(!clean.contains("sx_tok_deadbeef1234"));
        assert_eq!(count, 4);

        // Second pass must be a no-op (idempotent)
        let (clean2, count2) = sanitize_text(&clean);
        assert_eq!(clean2, clean);
        assert_eq!(count2, 0);
    }

    #[test]
    fn encode_enforces_max_frames_limit() {
        let mut dump = sample_crash_dump();
        dump.frames = (0..(MAX_FRAMES + 1))
            .map(|i| StackFrame::raw(0x40_0000 + i as u64, 0, 0))
            .collect();
        assert_eq!(
            dump.encode(),
            Err(CrashDumpError::LimitExceeded("frames"))
        );
    }
}
