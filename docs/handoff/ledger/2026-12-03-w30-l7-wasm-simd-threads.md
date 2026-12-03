# Wave 30 Lane 7 — WebAssembly SIMD128 & Threads Atomic Linear Memory

- **Date**: 2026-12-03
- **Lane**: W30-L7 (`l7-browser-creative`)
- **Branch**: `next-wave/w30-l7-wasm-simd-threads`
- **Crate**: `sex-wasm` (`#![no_std]` + `alloc`)

## Summary of Changes

1. **Extended `V128` SIMD128 Lane Operations (`crates/sex-wasm/src/simd_threads.rs`)**:
   - Added complete lane conversions, splats, `extract_lane`, and `replace_lane` across `i8x16`, `u8x16`, `i16x8`, `u16x8`, `i32x4`, `u32x4`, `i64x2`, `u64x2`, `f32x4`, and `f64x2`.
   - Added core SIMD128 instructions used by Figma/Skia, Photoshop Web, and Opus/AV1 Wasm codecs:
     - `i8x16_swizzle`, `i8x16_shuffle`, `v128_bitselect`, `v128_any_true`.
     - `i8x16_add_sat_s`/`u`, `i8x16_sub_sat_s`/`u`, `i16x8_add_sat_s`/`u`, `i16x8_sub_sat_s`/`u`.
     - `i32x4_dot_i16x8_s` (exact Wasm wrapping semantics on `i16::MIN * i16::MIN + i16::MIN * i16::MIN`), `i8x16_bitmask`, `i32x4_bitmask`.
     - `f32x4_abs`, `f32x4_neg`, `f32x4_pmin`, `f32x4_pmax` (exact Wasm SIMD128 IEEE-754 `NaN` and signed-zero semantics).
     - Bounds-checked `V128::v128_load` and `V128::v128_store`.
   - Preserved all existing `V128` and `AtomicWaitTable` APIs for 100% backward compatibility with `formal_guard_elision`.

2. **Added Safe Deterministic `AtomicLinearMemory` & `Trap` (`crates/sex-wasm/src/simd_threads.rs`)**:
   - Zero `unsafe` code, `#![no_std]` + `alloc`.
   - Enforces natural alignment (`4`-byte for `i32`, `8`-byte for `i64`; misaligned -> `Trap::UnalignedAtomic`) and bounds checking (`Trap::OutOfBounds`).
   - Implemented `i32_atomic_load`/`store`, `i32_atomic_rmw_add`/`sub`/`and`/`or`/`xor`/`xchg`, `i32_atomic_rmw_cmpxchg`, `i64_atomic_load`/`store`/`cmpxchg` (`i64_atomic_rmw_cmpxchg`), and `v128_load`/`v128_store`.
   - Implemented `memory_atomic_wait32`, `memory_atomic_wait64`, and `memory_atomic_notify` backed by a deterministic per-address FIFO waiter queue with `waiter_count` and `take_woken_waiters`.

3. **Wired Public Re-Exports (`crates/sex-wasm/src/lib.rs`)**:
   - Exported `AtomicLinearMemory` and `Trap` alongside existing `simd_threads` re-exports.

4. **Unit & Integration Test Verification**:
   - Added 10 new unit tests in `simd_threads::tests` (22 total in `simd_threads`, 48 total in `sex-wasm --lib`, plus 7 in `formal_guard_elision`).
   - `cargo test -p sex-wasm --lib simd_threads`: **22 passed, 0 failed, 0 warnings**
   - `cargo test -p sex-wasm --lib`: **48 passed, 0 failed, 0 warnings**
   - `cargo test -p sex-wasm --test formal_guard_elision`: **7 passed, 0 failed, 0 warnings**
