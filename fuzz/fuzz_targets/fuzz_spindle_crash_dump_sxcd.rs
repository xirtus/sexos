// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

extern crate alloc;

use alloc::collections::BTreeMap;
use libfuzzer_sys::fuzz_target;

// ---------------------------------------------------------------------------
// Wave 37 Spindle Structured Kernel & Userspace Crash Dump Analyzer (SXCD v1)
// ---------------------------------------------------------------------------
#[allow(dead_code, unused_imports)]
#[path = "../../apps/spindle/src/crash_dump_analyzer.rs"]
mod crash_dump_analyzer;

use crash_dump_analyzer::{
    classify_x86_64_fault, resolve_symbol, sanitize_crash_report, sanitize_text,
    walk_frame_pointers, CrashDump, CrashDumpError, FaultClassification, ModuleSymbol, StackFrame,
    X86_64RegisterFrame, MAX_FRAMES, MAX_RAW_STACK_BYTES, MAX_SYMBOLS, NULL_PAGE_LIMIT, PF_ERR_ID,
    PF_ERR_PK, PF_ERR_PRESENT, PF_ERR_USER, PF_ERR_WRITE, SXCD_MAGIC, SXCD_VERSION,
    VECTOR_DIVIDE_ERROR, VECTOR_GENERAL_PROTECTION, VECTOR_KERNEL_PANIC, VECTOR_PAGE_FAULT,
};

const MAX_INPUT_LEN: usize = 8192;

struct ByteCursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> ByteCursor<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn next_u8(&mut self) -> u8 {
        if self.pos < self.data.len() {
            let b = self.data[self.pos];
            self.pos += 1;
            b
        } else {
            0
        }
    }

    fn next_bool(&mut self) -> bool {
        (self.next_u8() & 1) != 0
    }

    fn next_u16(&mut self) -> u16 {
        u16::from_le_bytes([self.next_u8(), self.next_u8()])
    }

    fn next_u32(&mut self) -> u32 {
        u32::from_le_bytes([
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
        ])
    }

    fn next_u64(&mut self) -> u64 {
        u64::from_le_bytes([
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
        ])
    }

    fn next_bytes(&mut self, max_len: usize) -> &'a [u8] {
        let avail = self.data.len().saturating_sub(self.pos);
        let len = (self.next_u8() as usize).min(max_len).min(avail);
        let slice = &self.data[self.pos..self.pos + len];
        self.pos += len;
        slice
    }

    fn next_ascii_ident(&mut self, min_len: usize, max_len: usize) -> String {
        const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789_-";
        let span = max_len.saturating_sub(min_len).max(1);
        let len = min_len + (usize::from(self.next_u8()) % span);
        let mut out = String::with_capacity(len);
        for _ in 0..len {
            let ch = ALPHABET[usize::from(self.next_u8()) % ALPHABET.len()] as char;
            out.push(ch);
        }
        out
    }

    fn next_string(&mut self, max_len: usize) -> String {
        String::from_utf8_lossy(self.next_bytes(max_len)).into_owned()
    }
}

fn build_fuzzed_crash_dump(c: &mut ByteCursor<'_>, note: String) -> CrashDump {
    let frame_count = usize::from(c.next_u8() % 8) + 1;
    let mut frames = Vec::with_capacity(frame_count);
    for i in 0..frame_count {
        let ip = 0x0040_1000u64.wrapping_add((i as u64) * 0x40 + u64::from(c.next_u8() & 0x3F));
        let bp = 0x7FFF_FF01_0000u64.wrapping_add((i as u64) * 0x40);
        let sp = bp.saturating_sub(0x20);
        frames.push(StackFrame::raw(ip, bp, sp));
    }

    let sym_count = usize::from(c.next_u8() % 6) + 1;
    let mut symbols = Vec::with_capacity(sym_count);
    for i in 0..sym_count {
        symbols.push(ModuleSymbol {
            module_name: format!("organ_{}", c.next_u8() % 4),
            symbol_name: format!("fn_{}", i),
            base_addr: 0x0040_1000u64.wrapping_add((i as u64) * 0x40),
            size: 0x40,
        });
    }

    let raw_stack_len = (usize::from(c.next_u8()) % 128) + 8;
    let mut raw_stack_bytes = Vec::with_capacity(raw_stack_len);
    for _ in 0..raw_stack_len {
        raw_stack_bytes.push(c.next_u8());
    }

    CrashDump {
        pid: c.next_u32(),
        pd_id: c.next_u32(),
        organ_name: format!("spindle_{}", c.next_ascii_ident(3, 10)),
        is_kernel: c.next_bool(),
        vector: match c.next_u8() % 5 {
            0 => VECTOR_PAGE_FAULT,
            1 => VECTOR_DIVIDE_ERROR,
            2 => VECTOR_GENERAL_PROTECTION,
            3 => VECTOR_KERNEL_PANIC,
            _ => c.next_u8(),
        },
        timestamp_ns: c.next_u64(),
        stack_guard_low: 0x0000_7FFF_FF00_0000,
        stack_guard_high: 0x0000_7FFF_FF00_4000,
        registers: X86_64RegisterFrame {
            rip: frames[0].ip,
            rsp: 0x0000_7FFF_FF01_0000,
            rbp: 0x0000_7FFF_FF01_0040,
            cr2: u64::from(c.next_u16()),
            error_code: u64::from(c.next_u8()),
            pkru: c.next_u32(),
            rflags: 0x0000_0246,
        },
        frames,
        symbols,
        raw_stack_bytes,
        diagnostic_note: note,
    }
}

/// Mode 0: Raw SXCD v1 binary decoder fuzzing + strict CRC-32 validation invariants.
fn fuzz_sxcd_codec_and_crc32(raw_payload: &[u8], c: &mut ByteCursor<'_>) {
    // 1. Feed raw fuzzed bytes directly to CrashDump::decode.
    if let Ok(mut decoded) = CrashDump::decode(raw_payload) {
        assert!(decoded.frames.len() <= MAX_FRAMES);
        assert!(decoded.symbols.len() <= MAX_SYMBOLS);
        assert!(decoded.raw_stack_bytes.len() <= MAX_RAW_STACK_BYTES);

        let reencoded = decoded
            .encode()
            .expect("valid decoded CrashDump must re-encode");
        assert_eq!(&reencoded[0..4], &SXCD_MAGIC);
        assert_eq!(
            u16::from_le_bytes([reencoded[4], reencoded[5]]),
            SXCD_VERSION
        );
        let roundtrip = CrashDump::decode(&reencoded).expect("re-encoded dump must decode");
        assert_eq!(roundtrip, decoded);

        // Tamper a payload byte after magic+version -> must fail CRC-32 check.
        let mut flipped = reencoded.clone();
        let tamper_idx = 6 + (usize::from(c.next_u8()) % (flipped.len() - 6));
        flipped[tamper_idx] ^= c.next_u8() | 1;
        assert!(
            matches!(
                CrashDump::decode(&flipped),
                Err(CrashDumpError::ChecksumMismatch { .. })
            ),
            "bitflip in SXCD v1 payload/CRC must fail ChecksumMismatch"
        );

        decoded.symbolize_frames();
        let report = sanitize_crash_report(&decoded);
        assert!(report.backtrace.len() <= MAX_FRAMES);
        let _ = report.format_report();
    }

    // 2. Synthesize a structured SXCD v1 dump and strictly verify CRC-32, magic, version, and EOF guards.
    let note = c.next_string(96);
    let dump = build_fuzzed_crash_dump(c, note);
    let encoded = dump.encode().expect("bounded CrashDump must encode");
    assert_eq!(&encoded[0..4], &SXCD_MAGIC);
    assert_eq!(CrashDump::decode(&encoded), Ok(dump));

    // Bitflip inside payload (offset >= 6, before 4-byte CRC trailer) -> ChecksumMismatch.
    let mut bad_payload = encoded.clone();
    let payload_len = bad_payload.len() - 4;
    let idx = 6 + (usize::from(c.next_u8()) % (payload_len - 6));
    bad_payload[idx] ^= c.next_u8() | 1;
    assert!(
        matches!(
            CrashDump::decode(&bad_payload),
            Err(CrashDumpError::ChecksumMismatch { .. })
        ),
        "payload corruption must be caught by SXCD v1 IEEE CRC-32"
    );

    // Bitflip inside CRC-32 trailer -> ChecksumMismatch.
    let mut bad_crc = encoded.clone();
    let crc_off = bad_crc.len() - 4 + (usize::from(c.next_u8()) % 4);
    bad_crc[crc_off] ^= c.next_u8() | 1;
    assert!(
        matches!(
            CrashDump::decode(&bad_crc),
            Err(CrashDumpError::ChecksumMismatch { .. })
        ),
        "CRC-32 trailer corruption must fail ChecksumMismatch"
    );

    // Bad magic -> InvalidMagic.
    let mut bad_magic = encoded.clone();
    bad_magic[0] ^= 0xFF;
    assert!(matches!(
        CrashDump::decode(&bad_magic),
        Err(CrashDumpError::InvalidMagic(_))
    ));

    // Unsupported version -> UnsupportedVersion.
    let mut bad_ver = encoded.clone();
    let bogus_ver = c.next_u16().max(2);
    bad_ver[4..6].copy_from_slice(&bogus_ver.to_le_bytes());
    assert_eq!(
        CrashDump::decode(&bad_ver),
        Err(CrashDumpError::UnsupportedVersion(bogus_ver))
    );

    // Truncated below fixed header + CRC -> UnexpectedEof.
    let trunc_len = usize::from(c.next_u8()) % 99;
    assert_eq!(
        CrashDump::decode(&encoded[..trunc_len.min(encoded.len())]),
        Err(CrashDumpError::UnexpectedEof)
    );
}

/// Mode 1: Bounded x86_64 frame-pointer stack walk (<= 64) with cycle, alignment, and depth guards.
fn fuzz_bounded_frame_walk(c: &mut ByteCursor<'_>) {
    // 1. Arbitrary fuzzed frame-pointer graph (may contain cycles, unaligned pointers, overflow).
    let mut mem: BTreeMap<u64, u64> = BTreeMap::new();
    let base_bp = 0x0000_7FFF_0000_1000u64;
    let node_count = usize::from(c.next_u8() % 96) + 1;
    for i in 0..node_count {
        let bp = base_bp + (i as u64) * 0x10;
        let saved_rbp = match c.next_u8() % 5 {
            0 => bp + 0x10,                 // monotonic next frame
            1 => bp,                        // self-cycle
            2 => bp.saturating_sub(0x10),   // backward cycle
            3 => bp + 3,                    // unaligned pointer
            _ => c.next_u64(),              // arbitrary address
        };
        let saved_rip = if c.next_bool() {
            0x0040_0000u64 + (i as u64) * 0x10 + 1
        } else {
            c.next_u64()
        };
        mem.insert(bp, saved_rbp);
        mem.insert(bp + 8, saved_rip);
    }

    let init_rip = 0x0040_0001u64;
    let init_rbp = if c.next_bool() { base_bp } else { c.next_u64() };
    let init_rsp = init_rbp.saturating_sub(0x10);
    let frames = walk_frame_pointers(init_rip, init_rbp, init_rsp, |addr| mem.get(&addr).copied());
    assert!(
        !frames.is_empty() && frames.len() <= MAX_FRAMES,
        "walk_frame_pointers must always stay bounded <= {} frames, got {}",
        MAX_FRAMES,
        frames.len()
    );

    // 2. Guaranteed deep chain (> 64 valid monotonic frames) must hard-cap at exactly MAX_FRAMES (64).
    let deep_len = MAX_FRAMES + 1 + usize::from(c.next_u8() % 48);
    let mut deep_mem: BTreeMap<u64, u64> = BTreeMap::new();
    let deep_base = 0x0010_0000u64;
    for i in 0..deep_len {
        let bp = deep_base + (i as u64) * 0x20;
        deep_mem.insert(bp, bp + 0x20);
        deep_mem.insert(bp + 8, 0x0050_0000 + (i as u64) * 0x10);
    }
    let deep_frames = walk_frame_pointers(0x0050_0000, deep_base, deep_base - 0x20, |addr| {
        deep_mem.get(&addr).copied()
    });
    assert_eq!(
        deep_frames.len(),
        MAX_FRAMES,
        "deep monotonic stack must cap at exactly MAX_FRAMES (64)"
    );

    // 3. Explicit self-cycle must terminate immediately without looping.
    let mut cyclic: BTreeMap<u64, u64> = BTreeMap::new();
    cyclic.insert(0x2000, 0x2000);
    cyclic.insert(0x2008, 0x0040_9999);
    let cyc_frames =
        walk_frame_pointers(0x0040_0001, 0x2000, 0x1FF0, |addr| cyclic.get(&addr).copied());
    assert!(cyc_frames.len() <= 2);

    // 4. Exercise resolve_symbol with fuzzed module symbol table including edge sizes/addresses.
    let mut syms = Vec::new();
    let n_syms = usize::from(c.next_u8() % 8);
    for i in 0..n_syms {
        syms.push(ModuleSymbol {
            module_name: format!("mod_{i}"),
            symbol_name: format!("sym_{i}"),
            base_addr: c.next_u64(),
            size: u64::from(c.next_u16()),
        });
    }
    let _ = resolve_symbol(&syms, c.next_u64());
}

/// Mode 2: Privacy redaction stripping `/home/`, `/Users/`, `Bearer ` tokens, and raw stack bytes.
fn fuzz_privacy_redaction(c: &mut ByteCursor<'_>) {
    let username = format!("u{}", c.next_ascii_ident(4, 12));
    let bearer_tok = format!("tok{}", c.next_ascii_ident(8, 24));
    let kv_secret = format!("sec{}", c.next_ascii_ident(6, 16));
    let extra_noise = c.next_string(48);

    let home_path = format!("/home/{username}/vault/config.toml");
    let users_path = format!("/Users/{username}/Documents/key.pem");
    let bearer_str = format!("Bearer {bearer_tok}");
    let jwt_str = format!("eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJ{username}In0.sig{kv_secret}");
    let note = format!(
        "fault opening {home_path} and {users_path} auth=\"{bearer_str}\" access_token={kv_secret} jwt={jwt_str} sx_tok_{kv_secret} {extra_noise}"
    );

    let dump = build_fuzzed_crash_dump(c, note);
    let raw_stack_len = dump.raw_stack_bytes.len();
    assert!(raw_stack_len > 0);

    let report = sanitize_crash_report(&dump);
    assert_eq!(
        report.raw_stack_bytes_stripped, raw_stack_len,
        "all raw stack bytes must be stripped from SanitizedCrashReport"
    );
    assert!(report.backtrace.len() <= MAX_FRAMES);

    // Strict privacy redaction invariants:
    // 1. `/home/<user>/` and `/Users/<user>/` must be redacted.
    let home_needle = format!("/home/{username}/");
    let users_needle = format!("/Users/{username}/");
    assert!(
        report.sanitized_note.contains("/home/<REDACTED>/vault/config.toml"),
        "expected /home/<REDACTED>/ in sanitized note, got: {}",
        report.sanitized_note
    );
    assert!(
        !report.sanitized_note.contains(&home_needle),
        "raw /home/<user>/ path leaked in sanitized note: {}",
        report.sanitized_note
    );
    assert!(
        report.sanitized_note.contains("/Users/<REDACTED>/Documents/key.pem"),
        "expected /Users/<REDACTED>/ in sanitized note"
    );
    assert!(
        !report.sanitized_note.contains(&users_needle),
        "raw /Users/<user>/ path leaked in sanitized note"
    );

    // 2. `Bearer <token>` must be redacted.
    assert!(
        report.sanitized_note.contains("Bearer <REDACTED>"),
        "expected Bearer <REDACTED> in sanitized note, got: {}",
        report.sanitized_note
    );
    assert!(
        !report.sanitized_note.contains(&bearer_tok),
        "raw Bearer token leaked in sanitized note: {}",
        report.sanitized_note
    );

    // 3. KV secret & prefixed token must be redacted.
    assert!(report.sanitized_note.contains("access_token=<REDACTED>"));
    assert!(!report.sanitized_note.contains(&kv_secret));
    assert!(report.redactions_applied >= 4);

    // 4. Rendered Spindle console report must also never leak secrets.
    let rendered = report.format_report();
    assert!(!rendered.contains(&home_needle));
    assert!(!rendered.contains(&users_needle));
    assert!(!rendered.contains(&bearer_tok));
    assert!(!rendered.contains(&kv_secret));

    // 5. Idempotence check on sanitized note + arbitrary UTF-8 fuzzing of sanitize_text.
    let (second_pass, second_count) = sanitize_text(&report.sanitized_note);
    assert_eq!(second_pass, report.sanitized_note);
    assert_eq!(second_count, 0);

    let arbitrary_text = c.next_string(128);
    let (clean_arb, _) = sanitize_text(&arbitrary_text);
    let (clean_arb2, count_arb2) = sanitize_text(&clean_arb);
    assert_eq!(clean_arb2, clean_arb);
    assert_eq!(count_arb2, 0);
}

/// Mode 3: x86_64 fault classification across exception vectors & page-fault error bits.
fn fuzz_fault_classification(c: &mut ByteCursor<'_>) {
    let guard_lo = 0x0000_7FFF_0000_0000u64;
    let guard_hi = 0x0000_7FFF_0000_4000u64;

    let regs = X86_64RegisterFrame {
        rip: c.next_u64(),
        rsp: c.next_u64(),
        rbp: c.next_u64(),
        cr2: c.next_u64(),
        error_code: c.next_u64(),
        pkru: c.next_u32(),
        rflags: c.next_u64(),
    };
    let vector = c.next_u8();
    let cls = classify_x86_64_fault(vector, &regs, guard_lo, guard_hi);
    let _ = cls.as_str();

    // Deterministic priority checks:
    let pku_regs = X86_64RegisterFrame {
        error_code: regs.error_code | PF_ERR_PK | PF_ERR_PRESENT | PF_ERR_USER,
        ..regs.clone()
    };
    assert_eq!(
        classify_x86_64_fault(VECTOR_PAGE_FAULT, &pku_regs, guard_lo, guard_hi),
        FaultClassification::PkuProtectionKeyViolation
    );

    let nx_regs = X86_64RegisterFrame {
        error_code: (regs.error_code & !PF_ERR_PK) | PF_ERR_ID,
        ..regs.clone()
    };
    assert_eq!(
        classify_x86_64_fault(VECTOR_PAGE_FAULT, &nx_regs, guard_lo, guard_hi),
        FaultClassification::NxExecutionFault
    );

    let null_regs = X86_64RegisterFrame {
        cr2: u64::from(c.next_u16()) % NULL_PAGE_LIMIT,
        rsp: guard_hi + 0x1000,
        error_code: PF_ERR_USER,
        ..regs.clone()
    };
    assert_eq!(
        classify_x86_64_fault(VECTOR_PAGE_FAULT, &null_regs, guard_lo, guard_hi),
        FaultClassification::NullPointerDeref
    );

    let ro_regs = X86_64RegisterFrame {
        cr2: 0x0040_1000,
        rsp: guard_hi + 0x1000,
        error_code: PF_ERR_PRESENT | PF_ERR_WRITE | PF_ERR_USER,
        ..regs.clone()
    };
    assert_eq!(
        classify_x86_64_fault(VECTOR_PAGE_FAULT, &ro_regs, guard_lo, guard_hi),
        FaultClassification::WriteToReadOnly
    );

    assert_eq!(
        classify_x86_64_fault(VECTOR_DIVIDE_ERROR, &regs, guard_lo, guard_hi),
        FaultClassification::DivideByZero
    );
    assert_eq!(
        classify_x86_64_fault(VECTOR_GENERAL_PROTECTION, &regs, guard_lo, guard_hi),
        FaultClassification::GeneralProtection
    );
    assert_eq!(
        classify_x86_64_fault(VECTOR_KERNEL_PANIC, &regs, guard_lo, guard_hi),
        FaultClassification::KernelPanic
    );
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > MAX_INPUT_LEN {
        return;
    }

    let mode = data[0];
    let payload = &data[1..];
    let mut cursor = ByteCursor::new(payload);

    match mode % 5 {
        0 => fuzz_sxcd_codec_and_crc32(payload, &mut cursor),
        1 => fuzz_bounded_frame_walk(&mut cursor),
        2 => fuzz_privacy_redaction(&mut cursor),
        3 => fuzz_fault_classification(&mut cursor),
        _ => {
            fuzz_sxcd_codec_and_crc32(payload, &mut cursor);
            fuzz_bounded_frame_walk(&mut cursor);
            fuzz_privacy_redaction(&mut cursor);
            fuzz_fault_classification(&mut cursor);
        }
    }
});
