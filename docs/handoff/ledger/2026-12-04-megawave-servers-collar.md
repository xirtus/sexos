# Megawave port: servers/collar (Collar rights service)

2026-12-04. From Gemini's `backup/megawave/integrated` branch (fork point
`236e25a3`), applied as a diff onto master. Servers phase.

What came over (all new files; nothing on master changes):
- `servers/collar`: a standalone crate (own `[workspace]`, like the branch had
  it) with a `no_std` + `alloc` library and a Ring-3 `collar` binary behind the
  `ring3` feature. It builds on `crates/sex-collar` (ported in #1052).
  - wave 1 `61a3c115f`: `protocol`, `service`, `main.rs` (rights service,
    Silk Shell consent cards, diary).
  - wave 2 `3606be799`: rules hot-reload and the JSONL diary codec (`diary_codec`).
  - `e2236abeb`: `schedule` (`GrantGuard` time windows, rate limit, lock revocation).
  - wave 13 `63a9fc3ab`: `app_profiles`, `audit_ring` (hash-chained audit ring).
  - wave 21 `1da0b98a0`: `live_enforcer` (`CollarEnforcer`).
  - wave 22 `96f9e613e`: the integration test suite.
  - wave 26 `1280d46c5`: `ai_agent_guard` (agent action guard, taint, undo journal).
  - wave 40 `a88eeebf7`: `hotswap_state` (state capsule for a live hotswap).

Not wired into the image: Collar has no stage in `sexos_build_spec.toml` and
no BOOT entry, so this PR does not change what boots. Starting it is a later,
separate change.

Changed on the way:
- `hotswap_state.rs` carried its own copy of SHA-256; it now re-exports the one
  in `audit_ring.rs` (same FIPS 180-4 code, NIST vectors tested in both files).
- Two service tests looked for "Reboot"; master's `Right::Power` label is
  "power or reboot the machine" (changed in #1052), so they look for "reboot".

Reworded:
- `tests/formal_zero_trust.rs` -> `tests/zero_trust_invariants.rs`, described
  as an invariant/property test suite; `proof_*` test names -> `invariant_*`;
  "100%" -> "every".
- `hotswap_state`: "Zero-Drop" and "Zero-Capability-Inflation Proof" -> plain
  "live hotswap" and "zero-capability-inflation check".

Left out:
- Fuzz targets `fuzz_collar_enforcer_acpi` and
  `fuzz_copilot_devtools_collar_perms`: they also include sources from
  servers/sexacpi and app/devtools crates outside this slice; port them with
  the last of those pieces.

Tests: `cargo test` in `servers/collar` (58 unit + 7 integration, pass).
Image target: `RUSTFLAGS="-C relocation-model=pic -C link-arg=-pie" cargo build
--release --target x86_64-sex.json -Zbuild-std=core,compiler_builtins,alloc
-Zbuild-std-features=compiler-builtins-mem -Zjson-target-spec --manifest-path
servers/collar/Cargo.toml --features ring3` builds with no warnings.
