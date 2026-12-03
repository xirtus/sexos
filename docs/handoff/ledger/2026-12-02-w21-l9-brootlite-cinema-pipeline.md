# W21-L9 Handoff Ledger: Brootlite Unified Cinema Streaming Pipeline

- **Date:** 2026-12-02
- **Branch:** `next-wave/w21-l9-brootlite-cinema-pipeline`
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l9-kvm-scoreboard`
- **Owner:** W21-L9 (Brootlite Unified Cinema Streaming Pipeline Engineer)

## Summary
Implemented the `#![no_std]` + `alloc` unified cinema streaming pipeline in `apps/brootlite/src/cinema_pipeline.rs` and wired `mod cinema_pipeline;` into `apps/brootlite/src/main.rs`.

### Key Deliverables
- **`BrootliteSession` (`apps/brootlite/src/cinema_pipeline.rs`)**:
  - `resolve_streams`: fans out Stremio v3 stream queries across `AddonRouter`, enforcing `SandboxGate` domain, scheme, path-traversal, timeout, and payload-size permissions (auditing blocked addons in `ResolveReport.rejections`), updating per-addon EWMA latency & circuit breakers, and ranking resolved streams by resolution, codec, seeders, and addon latency via `StreamRanker`.
  - `start_swarm_playback`: initializes `SwarmPlaybackState` combining `SwarmPieceScheduler` (sequential playhead-window + moov-atom tail priority -> rarest-first -> endgame) and `TitForTatScheduler` peer unchoking, exposing `is_moov_tail_ready()`, `is_playback_ready()`, `buffered_bytes_ahead()`, and byte/piece seek reprioritization.
  - `attach_subtitles` / `resync_subtitles` / `subtitle_cue_at`: auto-detects and parses SRT / WebVTT / ASS via `smart_subs`, supports instant millisecond offset shifting and exact rational FPS drift resync (`23.976 <-> 25.0`), and serves `O(log N)` live cue lookups.
  - `build_qupid_handoff`: constructs and validates a wire-compatible `SXCH` v1 binary handoff payload (matching Qupid's `apps/play/src/cinema_receiver.rs` header, flags, FNV-1a 32-bit checksum, HTTP(S)-only scheme enforcement, and origin-scoped referrer/cookie-token isolation) for Cinema Fullscreen or Picture-in-Picture launch.
- **`apps/brootlite/src/main.rs`**: wired `mod cinema_pipeline;`.

## Verification
- **Host unit tests:** `rustc --edition=2021 --test apps/brootlite/src/cinema_pipeline.rs` -> **25 passed, 0 failed** (8 new end-to-end pipeline tests + 17 integrated tests across `addon_sandbox`, `catalog_rank`, `smart_subs`, `swarm_sched`).
- **SexOS target check:** `cargo check --manifest-path apps/brootlite/Cargo.toml --target x86_64-sex-app.json -Z build-std=core,alloc -Z build-std-features=compiler-builtins-mem -Z json-target-spec` -> **passed with 0 warnings in `brootlite`**.

## Files Touched
- `apps/brootlite/src/cinema_pipeline.rs` (created)
- `apps/brootlite/src/main.rs` (modified: wired `mod cinema_pipeline;`)
- `docs/handoff/ledger/2026-12-02-w21-l9-brootlite-cinema-pipeline.md` (created)
