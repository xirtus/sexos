# W27-L4 Handoff Ledger — Spindle GDB-RSP Interactive Debugger & DWARF Line Resolver

- **Date:** 2026-12-02
- **Lane:** W27-L4 (Spindle GDB-RSP Interactive Debugger & DWARF Line Resolver)
- **Branch:** `next-wave/w27-l4-spindle-gdb-debugger`
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l4-storage-net-speed`

## Summary of Changes

1. **Created `apps/spindle/src/gdb_rsp_client.rs`** (`#![no_std]` + `alloc`, soft-float safe):
   - **`RspPacket`**: `$payload#xx` checksum framing, modulo-256 checksum verification, binary escaping (`0x7d` XOR `0x20` for `$`, `#`, `}`, `*`), bounded RLE `*` response expansion (`expand_rle`, `MAX_RLE_OUTPUT_BYTES`), and streaming frame extraction (`decode_from_stream`).
   - **`GdbRspClient`**, **`StopReply::{Signal, Watchpoint, Exited, Terminated}`**, **`BreakpointKind::{Software, Hardware, WriteWatch, ReadWatch, AccessWatch}`**, **`ThreadId`**:
     - `qSupported` builder and feature capability parser (`PacketSize`, `+`/`-`/`?`/`=` flags).
     - `g`/`G` register hex encode/decode (supporting `xx` unavailable bytes and little-endian `u64` extraction) and `m`/`M` memory read/write codecs.
     - `Z0..Z4`/`z0..z4` software/hardware breakpoint and write/read/access watchpoint request builders with bounded local session table management (`MAX_BREAKPOINTS`).
     - `vCont?`, `vCont;c`, `vCont;s` execution control builders (optional thread scoping) and `S`/`T`/`W`/`X` stop-reply parsing (including `T05thread:...;`, `swbreak:`/`hwbreak:`, `watch:`/`rwatch:`/`awatch:`, and expedited register pairs).
   - **Unit tests (11 tests):** checksum/roundtrip, bad checksum rejection, escaping roundtrip, RLE expansion & overflow/invalid rejection, streaming/truncated packet recovery, `qSupported` negotiation, `g`/`G`/`m`/`M` codecs, `Z0..Z4`/`z0..z4` breakpoint management, `vCont` & `S`/`T`/`W`/`X` stop-reply parsing, and remote error/malformed input handling.

2. **Created `apps/spindle/src/dwarf_unwind.rs`** (`#![no_std]` + `alloc`, soft-float safe):
   - **`read_uleb128` / `read_sleb128`**: bounds-checked LEB128 decoders with strict 64-bit overflow and truncation detection.
   - **`DwarfLineTable` & `LineEntry { addr, file, line, column, is_stmt }`**:
     - DWARF v4 and v5 `.debug_line` header parser (32-bit & 64-bit DWARF, directory/file tables, v5 `DW_LNCT_*` / `DW_FORM_*` formats).
     - Full line-number program state machine executing standard (`DW_LNS_*`), extended (`DW_LNE_set_address`, `DW_LNE_end_sequence`, `DW_LNE_define_file`, `DW_LNE_set_discriminator`), and special opcodes with saturating/checked arithmetic and entry caps (`MAX_LINE_ENTRIES`).
     - O(log N) binary search `lookup(addr)` / `resolve(addr)` honoring sequence end boundaries across single and multi-unit `.debug_line` sections.
   - **Unit tests (5 tests):** ULEB128/SLEB128 edge cases & overflow/EOF, synthetic DWARF v4 execution & `addr -> file:line:col` lookup, synthetic DWARF v5 & multi-unit lookup, and exhaustive prefix-truncation / corrupt-input safety.

3. **Wired modules in `apps/spindle/src/main.rs`**:
   - Added `#[allow(dead_code)] mod gdb_rsp_client;` and `#[allow(dead_code)] mod dwarf_unwind;`.

## Verification

| Check | Result |
|---|---|
| `rustc -D warnings --edition=2021 --test apps/spindle/src/gdb_rsp_client.rs` | **11 passed, 0 failed, 0 warnings** |
| `rustc -D warnings --edition=2021 --test apps/spindle/src/dwarf_unwind.rs` | **5 passed, 0 failed, 0 warnings** |
| `cargo check --locked -p spindle --target x86_64-sex.json -Z build-std=core,alloc` | **PASS, 0 warnings in new modules** |
