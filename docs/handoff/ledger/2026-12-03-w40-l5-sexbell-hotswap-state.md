# Wave 40 Lane 5 — `SexBell` Glitchless Q15 Live Hotswap State Capsule

- **Date:** 2026-12-03
- **Lane:** W40-L5 (`l5-collar-bell-sext`)
- **Branch:** `next-wave/w40-l5-sexbell-hotswap-state`
- **Status:** Complete (10/10 unit tests PASS, `x86_64-sex.json` `no_std` check PASS, 0 warnings in touched files)

## Summary

Implemented the `SexBell` Glitchless Q15 Live Hotswap State Capsule in pure integer / Q15 fixed-point `#![no_std]` + `alloc` Rust (`#![forbid(unsafe_code)]`, zero external dependencies, `+soft-float` safe) to capture and restore active audio server state across live `sexbell` binary hotswaps without audible clicks/pops and with fail-closed Hardware Collar Mic Shutter enforcement.

## Files Modified

1. `servers/sexbell/src/hotswap_state.rs` *(created)*
   - `BellHotswapCapsule`: canonical little-endian wire encoding (`"SBHS"` magic, v1 schema, generation, master Q15 volume, active output device ID, shutter state, up to 64 active streams, and 32-byte FIPS 180-4 SHA-256 digest with constant-time verification).
   - `PreservedAudioStream`: captures `stream_id`, `owner_pd`, clamped `volume_q15` (`0..=32_768`), `muted`, `sample_rate_hz` (normalizing `0` to `48_000`), and the last `32` Q15 tail samples (`tail_samples_q15: [i16; 32]`).
   - `PreservedShutterState`: preserves `shutter_engaged` and `hardware_locked`, enforces bit-exact `0` silence on capture buffers when engaged, and provides `PreservedShutterState::FAIL_CLOSED` (`shutter_engaged = true, hardware_locked = true`).
   - `CrossfadeSpliceQ15` & `apply_hotswap_crossfade_q15`: pure `i64`-accumulated Q15 linear crossfade splice anchored at `tail_samples_q15[31]` with reflected tail interpolation and symmetric half-LSB rounding (`blend_q15`), supporting both one-shot and incremental multi-chunk DMA buffers with zero overflow.
   - `export_bell_state`, `hydrate_bell_state`, and `hydrate_bell_state_from_bytes`: deterministic export and fail-closed hydration—missing, truncated, malformed, or SHA-256-tampered capsules are rejected and hydrated strictly to `shutter_engaged = true, hardware_locked = true` (zero silence).
   - Built-in FIPS 180-4 `sha256` implementation (verified against NIST `"abc"` test vector).
2. `servers/sexbell/src/audio_pipeline.rs` *(edited)*
   - Mounted `#[path = "hotswap_state.rs"] pub mod hotswap_state;`.
3. `docs/handoff/ledger/2026-12-03-w40-l5-sexbell-hotswap-state.md` *(created)*
   - This handoff ledger.

## Verification

1. **Standalone host unit test suite (`-D warnings`)**:
   ```sh
   rustc --edition=2021 --test -D warnings servers/sexbell/src/hotswap_state.rs -o /tmp/w40_l5_test && /tmp/w40_l5_test
   ```
   - Result: **10 passed; 0 failed; 0 ignored** (`0.00s`, 0 warnings):
     - `test_sha256_nist_abc_vector`
     - `test_multi_stream_volume_mute_and_tail_preservation`
     - `test_crossfade_splice_eliminates_dc_step_pop_and_bounds_delta`
     - `test_crossfade_splice_extreme_i16_bounds_zero_overflow`
     - `test_incremental_chunked_crossfade_matches_oneshot`
     - `test_shutter_state_preserved_across_valid_hotswap`
     - `test_missing_capsule_fails_closed_shutter_engaged`
     - `test_sha256_tamper_refusal_and_fail_closed_shutter`
     - `test_malformed_and_truncated_wire_capsules_fail_closed`
     - `test_hydrated_server_applies_stream_crossfade_by_id`

2. **`no_std` SexOS target compilation check**:
   ```sh
   cargo check -p sexbell --target x86_64-sex.json -Z build-std=core,alloc -Z build-std-features=compiler-builtins-mem -Z json-target-spec
   ```
   - Result: **PASS** (exit code `0`, 0 warnings in `hotswap_state.rs` and `audio_pipeline.rs`).
