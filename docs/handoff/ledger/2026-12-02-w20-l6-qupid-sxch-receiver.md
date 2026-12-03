# 2026-12-02 Wave 20 Lane 6 — Qupid SXCH v1 Cinema Mode Receiver Wiring

- **Branch**: `next-wave/w20-l6-qupid-sxch-receiver`
- **Worktree**: `.worktrees/next-wave/l6-toolkit-spindle`
- **Role**: W20-L6 (Qupid SXCH v1 Cinema Mode Receiver Wiring Engineer)

## Summary of Changes

1. **`apps/play/src/cinema_receiver.rs`** (`#![no_std]` + `alloc`):
   - Implemented standalone `SXCH` v1 binary wire decoder & encoder (`decode_sxch_v1`, `encode_sxch_v1`, `fnv1a_32`) byte-for-byte compatible with `crates/sex-web/src/cinema_handoff.rs` (magic `b"SXCH"`, version `1`, flag/reserved validation, FNV-1a 32-bit checksum, trailing-byte rejection, size & chapter caps).
   - Enforced strict transport & credential security via `HandoffSecurityScope`: HTTP(S)-only scheme checks (rejecting `file:`, `javascript:`, `data:`, `blob:`, `ftp:`, `ws:`, embedded userinfo, CRLF injection), exact origin matching (scheme + lowercased host + effective port, including IPv6 literals), and `authorized_headers_for()` so `Referer` and `Cookie` tokens can never leak across origins.
   - Implemented `QupidCinemaSession`: hydrates Qupid playback state from a verified `SXCH` v1 packet — initializes `hls_dash::AbrController` at the handed-off ABR variant with EWMA priming for zero-rebuffer startup, configures exact-ms seek resume (`resume_pos_ms`, `current_pos_ms`, `playback_rate_milli` / `playback_rate`), sorts and navigates chapters (`current_chapter`, `next_chapter`, `prev_chapter`, `jump_to_chapter`), binds active subtitle/audio track IDs, and configures `spatial_audio::SpatialDownmixer` (Stereo / 5.1 / 7.1 + Bauer headphone crossfeed) inferred from track/codec hints or explicit overrides.
   - Added 7 unit tests in `cinema_receiver::tests` (plus transitive verification of `hls_dash` and `spatial_audio` suites under `rustc --test`).

2. **`apps/play/src/main.rs`**:
   - Wired `mod cinema_receiver;` into Qupid's binary crate root.

## Verification

- `rustc --edition=2021 --test apps/play/src/cinema_receiver.rs` -> **17 passed; 0 failed** (7 `cinema_receiver` + 5 `hls_dash` + 5 `spatial_audio`).
- `cargo check --manifest-path apps/play/Cargo.toml --target x86_64-sex-app.json -Z build-std=core,alloc -Z build-std-features=compiler-builtins-mem -Z json-target-spec` -> **PASS** (exit 0, zero warnings in `cinema_receiver.rs`).
