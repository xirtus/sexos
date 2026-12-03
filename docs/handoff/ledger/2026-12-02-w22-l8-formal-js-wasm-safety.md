# Wave 22, Lane 8 — Formal Wasm Peephole Equivalence & 4 GiB Guard-Page Soundness Proofs

- **Date**: 2026-12-02
- **Branch**: `next-wave/w22-l8-formal-js-wasm-safety`
- **Base**: `ba6077f7c`
- **Scope**: `crates/sex-wasm/tests/formal_guard_elision.rs`, `docs/handoff/ledger/2026-12-02-w22-l8-formal-js-wasm-safety.md`

## Deliverables

### Formal Proof Suite (`crates/sex-wasm/tests/formal_guard_elision.rs`)
1. **Peephole Optimizer Semantic Equivalence Proof** (`peephole_semantic_equivalence_500_randomized_programs`):
   - Reference stack-machine interpreter (`eval_wasm_ir`) covering every `WasmIrOp` variant (`Nop`, `I32Const`, `I64Const`, i32/i64 arithmetic/bitwise/shifts, `Drop`, `LocalGet`/`LocalSet`/`LocalTee`, `LocalAddConst`/`LocalSubConst`/`LocalMulConst`, `Barrier`).
   - Deterministically generates **500 randomized well-typed IR programs** (2,500 evaluations across boundary + 4 random initial local states per program) and proves:
     - `eval_wasm_ir(program, locals) == eval_wasm_ir(optimize_peephole(program).ops, locals)` for every program and state.
     - Length monotonicity (`optimized.ops.len() <= program.len()`) and idempotence (`optimize_peephole(&optimized.ops).ops == optimized.ops`).
     - Non-vacuity: verifies all rewrite families (`folded_consts`, `identity_simplifications`, `eliminated_drops`, `fused_superops`, `fused_local_tees`, `eliminated_nops`) fire across the corpus.
2. **4 GiB Guard-Page Bounds-Check Elision Soundness Proof** (`guard_page_elision_soundness_exhaustive_boundary_proof`, `guard_page_zero_guard_strict_reservation_boundary`, `guard_page_exact_tightness_and_policy_failure_modes`):
   - Exhaustively probes `base` in `{0, 1, 0x7FFF_FFFF, 0x8000_0000, 0xFFFF_FFFE, 0xFFFF_FFFF}`, `static_offset` across boundary + strided points in `0..=4 GiB + 64 KiB` plus `u64::MAX` overflow boundaries, `width` in `{1, 2, 4, 8, 16}` (plus `0`), `memory64` in `{false, true}`, and `guard_size` in `{0, 64 KiB, 2 GiB, 4 GiB}`.
   - Proves `classify_access` NEVER elides a bounds check if `memory64` is enabled or if ANY `base: u32` satisfies `(base as u64) + static_offset + width > reservation_bytes + guard_bytes` (or overflows `u64`), and that every elided access produces only `InBounds` or `HardwareGuardTrap` (never `EscapesGuardRegion`).
   - Proves exact tightness at `max_elidable_static_offset` (`guard_headroom == 0`) vs `max_elidable_static_offset + 1` (`OversizedStaticOffset`), strict zero-guard reservation enforcement, and all policy refusal reasons (`ZeroWidthAccess`, `IndexWraparoundRisk`, `GuardPagesDisabled`, `InsufficientReservation`).
3. **Wasm SIMD128 & Atomics Safety Proof** (`v128_integer_and_bitwise_algebraic_identities`, `v128_f32x4_nan_safety_signed_zero_and_commutativity`, `atomic_wait_table_unaligned_and_oob_rejection_safety`):
   - Proves algebraic identities across 256 randomized `V128` vectors for bitwise, `bitselect`, `i32x4` (wrapping arithmetic + mod-32 shift periodicity), `u8x16` (`add_sat`, `sub_sat`, `avgr`, `swizzle`), `i16x8` (`extmul_*`, `q15mulr_sat` including `-32768 * -32768 -> 32767`), and `f32x4` (canonical NaN propagation across non-canonical/signaling payloads, signed-zero `min`/`max`/`sqrt` tie-breaking, commutativity, identities, and bit-exact IEEE-754 `sqrt`/`fma` parity).
   - Proves `AtomicWaitTable::{wait32_in_memory, notify_in_memory}` strictly reject all unaligned (`addr & 3 != 0`) and out-of-bounds addresses across empty, 64-byte, and `0xFFFF_FFFC..=0xFFFF_FFFF` boundary ranges without corrupting active FIFO waiters.

## Verification Results
- `cargo test --locked -p sex-wasm --test formal_guard_elision`: **PASS** (7 passed, 0 failed, 0 warnings in `sex-wasm`).
- `cargo test --locked -p sex-wasm`: **PASS** (60 passed: 31 unit + 7 `formal_guard_elision` + 4 `layout` + 18 `run`, 0 failed, 0 warnings in `sex-wasm`).
