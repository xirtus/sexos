# Megawave port: sex-js and sex-wasm modules

2026-12-04. New host-tested modules from Gemini's `backup/megawave/integrated`
branch (fork point `236e25a3`), brought over as a diff onto master. They are
standalone library modules with their own tests: the existing script engine
and the `wasm` program do not call them yet.

What came over:
- sex-js: `shape_ic`, `typed_array_fast` (wave 9, `f58858b54`); `idb_store`
  (wave 11, `8a4d0ad04`); `regexp_engine` (Thompson NFA / PikeVM),
  `promise_microtask` (wave 15, `947f0a28b`); `generational_gc`,
  `string_intern` (wave 16, `a9454a7d2`); `fast_vm`, `es_modules` (wave 20,
  `f8f4bfd4f`); `es2022_compiler`, `collections_proxy` (wave 24, `cc0834c58`);
  `es2024_parser`, `es_stdlib`, `event_loop_timers`, `tier2_ssa_jit` (an SSA IR
  optimiser and interpreter, no machine code), `wasm_js_bridge`,
  `webcrypto_subtle` (SHA-2, HMAC, HKDF, PBKDF2, AES-GCM with NIST/RFC test
  vectors) and the `wpt_js_conformance` integration test (wave 30). `lib.rs`
  gains the module list and re-exports.
- sex-wasm: `simd_threads` (wave 10 `92a8a86b0`, extended in wave 30
  `99020d9a8`); `peephole_opt`, `linear_mem_guard` (wave 16, `54b6cfbcb`);
  `wasi_preview2`, `component_model` (wave 27, `d327f5fdd`); the property tests
  from wave 22 (`8248ca0ac`).
- Fuzz: `fuzz_es2024_stdlib_crypto` and `fuzz_js_regexp_promise` with their
  seeds and `[[bin]]` entries; `fuzz/Cargo.toml` gains `sex-js`.

Reworded:
- `sex-wasm/tests/formal_guard_elision.rs` is now `property_guard_elision.rs`:
  it runs randomised and boundary cases, so "formal verification" and "proofs"
  became "invariant/property test suite" and "checks" (also "proven"/"prove"
  in `linear_mem_guard`, `peephole_opt`, `simd_threads` comments and one regexp
  test name).
- `wpt_js_conformance.rs` says it is hand-written cases modelled on WPT/Test262,
  not the upstream suites. `shape_ic` "V8-class" became "V8-style".

Fixed on the way (found by running the fuzz targets, which did not run clean):
- `JsDate::from_utc_parts` underflowed in `days_from_civil` for day 0 (and
  overflowed for month 0 or huge years); out-of-range parts now give an invalid
  Date. Test added.
- `fuzz_es2024_stdlib_crypto`: its byte reader read the length byte after
  computing the bytes left, so it sliced past the end; `fuzz_js_regexp_promise`
  and the stdlib target sliced strings inside a UTF-8 character. Both fixed.

Left out (other lanes or cross-crate, to follow once those crates land):
- Fuzz targets that also need new sex-html, sex-http, sex-gl, sex-canvas or
  sex-web modules: `fuzz_es2022_dom_mv3`, `fuzz_gc_intern_sched`,
  `fuzz_hpack_wasm_opt`, `fuzz_js_fastvm_esm`, `fuzz_kaleidoscope_js_dom`,
  `fuzz_threejs_canvas_idb`, `fuzz_wasm_jit_workers_loop`, `fuzz_wasm_webgpu`.
- `fuzz_wasi_crossdress_mig` (needs the crossdress lane's crates).

Checks: `cargo test -p sex-js`, `cargo test -p sex-wasm` (host); release builds
of `apps/web` and `apps/wasm` for `x86_64-sex-app.json`; the two fuzz targets
built without sanitizer (debug assertions on) and run over their seeds plus
60-90 s of fuzzing each, clean after the fixes above.

Review fixes (Codex review on the PR):
- `typed_array_fast`: `TypedElement` is now sealed (private supertrait on `f32`,
  `u16`, `u32`, `u8`), so outside code cannot implement it for a type that would
  make `from_bytes` produce invalid values or misaligned slices.
- `regexp_engine::find_all`: after an empty match the search restarted from the
  old position instead of from the match, so `/$/g` on `"abc"` matched four times
  (`replace_all` gave `abcXXXX`). It now restarts one character after the match
  and stops after an empty match at the end; tests added.
- `generational_gc::add_root`: a root added during an incremental major cycle was
  not shaded and could be collected. Marking now shades it Gray (traced by
  `step_mark`); during sweeping, everything it reaches that is unswept and White
  is turned Black. Test covers both phases.
- Also: `es_modules::split_clause_and_from` stepped byte by byte and sliced the
  source with `s[i..]`, which panicked on a non-ASCII identifier before `from`;
  it compares bytes now. Test added.
