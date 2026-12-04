# Wave 37 Lane 6 — Structured Kernel & Userspace Crash Dump Analyzer (`Spindle`)

- **Date:** 2026-12-03
- **Lane:** W37-L6
- **Branch:** `next-wave/w37-l6-crash-dump-analyzer`
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l6-toolkit-spindle`
- **Scope:** `apps/spindle/src/crash_dump_analyzer.rs`, `apps/spindle/src/main.rs`, `docs/handoff/ledger/2026-12-03-w37-l6-crash-dump-analyzer.md`

## Summary

Implemented Spindle's **`#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, zero-dependency** Structured Kernel & Userspace Crash Dump Analyzer in `apps/spindle/src/crash_dump_analyzer.rs` and mounted `pub mod crash_dump_analyzer;` in `apps/spindle/src/main.rs`:

1. **Core Exported Types:** `CrashDump`, `X86_64RegisterFrame`, `FaultClassification`, `StackFrame`, `ModuleSymbol`, `SanitizedCrashReport`, and `CrashDumpError`.
2. **Deterministic `SXCD` v1 Binary Codec:** Encodes and decodes structured crash dumps carrying `pid`, `pd_id`, `organ_name`, kernel/userspace domain flag, exception `vector`, `SexTime` `timestamp_ns`, stack guard bounds, `X86_64RegisterFrame` (`rip`, `rsp`, `rbp`, `cr2`, `error_code`, `pkru`, `rflags`), bounded stack frames (`MAX_FRAMES = 64`), module symbol lookup table (`MAX_SYMBOLS = 1024`), raw stack snapshot (`MAX_RAW_STACK_BYTES = 4096`), and diagnostic note. Enforces strict magic (`b"SXCD"`), version (`1`), reserved-bit, length-limit, UTF-8, trailing-byte, and IEEE 802.3 CRC-32 integrity checks.
3. **Accurate x86_64 Fault Classification (`classify_x86_64_fault`):** Classifies `PkuProtectionKeyViolation` (`error_code & (1 << 5) != 0`), `NxExecutionFault` (`error_code & (1 << 4) != 0`), `StackGuardOverflow`, `NullPointerDeref` (`cr2 < 0x1000`), `WriteToReadOnly`, `DivideByZero`, `GeneralProtection`, and `KernelPanic`.
4. **Bounded Frame-Pointer Stack Unwind & Symbol Resolution:** `walk_frame_pointers` unwinds x86_64 frame-pointer chains up to `MAX_FRAMES = 64` with alignment, monotonicity, and cycle guards; `resolve_symbol` / `CrashDump::symbolize_frames` maps instruction pointers to `(module_name, symbol_name, symbol_offset)`.
5. **Privacy-Sanitized Crash Report (`sanitize_crash_report`):** Strips all raw stack memory bytes while recording `raw_stack_bytes_stripped`, redacts user home paths (`/home/<user>/...` -> `/home/<REDACTED>/...`, `/Users/<user>/...` -> `/Users/<REDACTED>/...`), bearer/basic credentials, key-value secrets, JWTs, and prefixed tokens idempotently, and preserves fault classification, register frame, and symbolized backtrace with `SanitizedCrashReport::format_report()`.

## Verification

- `rustc --edition=2021 --test -D warnings apps/spindle/src/crash_dump_analyzer.rs -o /tmp/w37_l6_test && /tmp/w37_l6_test`: **0 warnings, 9/9 passed**.
- `cargo check --target x86_64-sex.json -Z build-std=core,alloc -Z build-std-features=compiler-builtins-mem -p spindle`: **PASS** (0 warnings in `crash_dump_analyzer.rs`).

## Files Touched

- `apps/spindle/src/crash_dump_analyzer.rs` (created)
- `apps/spindle/src/main.rs` (mounted `pub mod crash_dump_analyzer;`)
- `docs/handoff/ledger/2026-12-03-w37-l6-crash-dump-analyzer.md` (created)
