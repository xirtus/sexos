# Wave 9, Lane 1 — Kaleidoscope JS/Bobbin JIT Hidden-Class ICs & TypedArray Fast-Math

- **Date:** 2026-12-02
- **Branch:** `next-wave/w9-l1-js-bobbin-ic` (base `41b60055f`)
- **Worktree:** `.worktrees/next-wave/l1-kernel-pass2`
- **Scope:** `crates/sex-js/src/{shape_ic.rs,typed_array_fast.rs,lib.rs}`, `docs/handoff/ledger/2026-12-02-w9-l1-js-bobbin-ic.md`

## Summary

1. **V8-Class Hidden-Class Shapes & Inline Caches (`crates/sex-js/src/shape_ic.rs`, mounted in `lib.rs`):**
   - Implemented `#![no_std]` + `alloc` `ShapeTable` with deterministic shape-transition trees (`add_property(shape_id, key_hash) -> (new_shape_id, slot_idx)` and fallible `try_add_property`), reusing existing transitions when objects add properties in the same order and preserving idempotency for already-present keys.
   - Implemented `Copy`, stack-allocated, zero-alloc-on-hit `PropertyIc`:
     - `Uninitialized`
     - `Monomorphic { shape_id, slot }` (1 integer guard)
     - `Polymorphic([(shape_id, slot); 4])` (unrolled 4-way shape guard with `INVALID_SHAPE` sentinel)
     - `Megamorphic` (falls back to zero-alloc `ShapeTable::lookup_slot`)
   - Added `fnv1a_64` (`const fn`) for compile-time property key hashes and `SlotObject<T>` for O(1) direct slot indexing (`get_cached`, `get_cached_mut`) targeting Three.js/React hot loops (`mesh.position.x`, `matrix.elements`).
   - Added 5 unit tests covering transition reuse & branching, idempotent property re-addition, `Uninitialized -> Monomorphic -> Polymorphic (2..4) -> Megamorphic` lifecycle, Three.js hot-loop simulation, and hit latency benchmarking (`9.78 ns/op` monomorphic IC hit vs `115.63 ns/op` ancestor chain walk in debug build — **11.82x speedup**).

2. **Zero-Copy `TypedArray` Fast Math (`crates/sex-js/src/typed_array_fast.rs`, mounted in `lib.rs`):**
   - Implemented `#![no_std]` zero-alloc, bounds-checked zero-copy typed views (`TypedSlice`, `TypedSliceMut`) for `Float32Array` (`f32`), `Uint16Array` (`u16`), `Uint32Array` (`u32`), and `Uint8ClampedArray` (`u8`), with strict `subarray`, ECMA-262 negative-index `subarray_clamped`, bulk `set`, and alignment-checked `from_bytes` / `from_bytes_mut`.
   - Implemented bulk WebGL / Three.js / WebAudio kernels with exact IEEE-754 arithmetic:
     - `mat4_mul_f32` & `mat4_mul_f32_slice`: column-major 4x4 matrix multiplication.
     - `mat4_transform_vec3_batch`: in-place transformation of N packed XYZ vertices with division-free affine fast path and exact perspective divide fallback.
     - `vec3_normalize_batch`: in-place normalization of N packed XYZ vectors (zero-vector safe, backed by bit-exact `#![no_std]` `sqrt_f32` verified against `f32::sqrt` including subnormals).
     - `f32_lerp_batch`: element-wise linear interpolation (`a + (b - a) * t`).
     - `pack_interleaved_vbo`: interleaves position / optional normal / optional UV buffers into a single VBO `Float32Array`.
     - `u16_to_u32_indices` (index widening with `base_vertex` offset) and `f32_to_u8_clamped` / `to_uint8_clamp` (ECMA-262 `ToUint8Clamp` round-half-to-even).
   - Added 7 unit tests verifying bit-exact IEEE-754 `sqrt_f32`, matrix multiplication, affine & projective vertex batch transforms, vector normalization & zero-vector safety, lerp, interleaved VBO packing, zero-copy pointer identity, and bounds/alignment error handling.

## Verification

- `cargo test --locked -p sex-js --lib`: **PASS (16/16)**, 0 warnings in `sex-js`.
- `cargo test --locked -p sex-js --lib --features baseline-jit`: **PASS (22/22)**, 0 warnings in `sex-js`.
- `cargo test --locked -p sex-js --lib shape_ic::tests::benchmark_ic_hit_latency -- --nocapture`: **PASS** (`mono_ic=9.78 ns/op`, `chain_walk=115.63 ns/op`, `11.82x` speedup).
- `cargo check --locked -p sex-js --target x86_64-unknown-none`: **PASS**, 0 warnings in `sex-js` (`#![no_std]` bare-metal clean).
- `cargo test --locked -p sex-bobbin --lib`: **PASS**.
