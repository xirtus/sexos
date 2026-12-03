# Wave 16, Lane 9 — SexWasm Tier-1 Peephole Optimizer & 4 GiB Guard-Page Elider

- **Branch**: `next-wave/w16-l9-sexwasm-tier1-opt`
- **Exclusive write scope**: `crates/sex-wasm/src/peephole_opt.rs`, `crates/sex-wasm/src/linear_mem_guard.rs`, `crates/sex-wasm/src/lib.rs`, `docs/handoff/ledger/2026-12-02-w16-l9-sexwasm-tier1-opt.md`
- **Status**: COMPLETE

---

## 1. Linear-Time Single-Pass Wasm IR Peephole Optimizer (`crates/sex-wasm/src/peephole_opt.rs`)

- Implemented `#![no_std]` + `alloc` streaming tail-window optimizer (`WasmIrOp`, `PeepholeStats`, `PeepholeResult`, `optimize_peephole`) with a strict shrinking-tail invariant guaranteeing $O(N)$ linear time across an $N$-op IR stream.
- Rewrite coverage:
  - **Constant folding**: cascading `Const + Const + Add/Sub/Mul/And/Or/Xor/Shl/ShrS/ShrU -> Const` for `i32` (wrapping arithmetic & mod-32 shift masking) and `i64`.
  - **Identity & annihilation rules**: `x + 0 -> x`, `x - 0 -> x`, `x * 1 -> x`, `x * 0 -> 0` (preserving stack balance via `Drop; Const(0)` for non-pure stack producers), `x & -1 -> x`, `x & 0 -> 0`, `x | 0 -> x`, `x ^ 0 -> x`, `x << 0 -> x`, `x - x -> 0`, `x ^ x -> 0`, and commutative left-hand identities on `LocalGet`.
  - **Dead-stack elimination**: `Nop` stripping, `Const; Drop -> nop`, `LocalGet; Drop -> nop`, pure superop `+ Drop -> nop`, and `LocalTee(i); Drop -> LocalSet(i)`.
  - **Local-tee & superinstruction fusion**: `LocalSet(i); LocalGet(i) -> LocalTee(i)`, `LocalGet(i); I32Const(c); I32Add -> LocalAddConst { local, imm }` (plus `LocalSubConst`, `LocalMulConst`, and chained `LocalAddConst + I32Const + I32Add` folding), respecting `Barrier` boundaries.
  - **Stats**: tracks `folded_consts`, `eliminated_drops`, `fused_superops`, `fused_local_tees`, `identity_simplifications`, `eliminated_nops`, `input_ops`, and `output_ops`.

---

## 2. 4 GiB + 4 GiB Guard-Page Bounds-Check Elision Verifier (`crates/sex-wasm/src/linear_mem_guard.rs`)

- Implemented `#![no_std]` static bounds-check elision verifier (`GuardPagePolicy`, `BoundsCheckReason`, `MemAccessPlan`, `classify_access`, `max_elidable_static_offset`, `RuntimeAccessOutcome`, `evaluate_access_in_region`).
- Proves statically when `(u32::MAX as u64) + static_offset + access_width <= reservation_bytes + guard_bytes` under zero-extended `memory32` addressing, enabling zero-branch hardware-trapping loads/stores (`MemAccessPlan::ElidedGuardPage`).
- Rejects elision with explicit `BoundsCheckReason` for `memory64`, non-guard-paged sandboxes, missing 64-bit index zero-extension (`u32::MAX` wraparound risk), zero-width accesses, insufficient reservations, and oversized static offsets / `u64` overflow.

---

## 3. Exports & Verification

- Exported `pub mod peephole_opt;` and `pub mod linear_mem_guard;` in `crates/sex-wasm/src/lib.rs`.
- `cargo test --locked -p sex-wasm`: **53 passed, 0 failed, 0 new warnings** (31 unit tests including 11 new tests — 6 in `peephole_opt` with stack-machine semantic equivalence verification and 5 in `linear_mem_guard` covering `u32::MAX` wraparound safety and boundary invariants — plus 4 `layout` and 18 `run` integration tests).
- `cargo check --locked -p sex-wasm`: **PASS** (`#![no_std]` + `alloc`, 0 warnings).
