# Wave 13, Lane 1 — X9 End-to-End Remote OS Fabric Ledger

- **Date**: 2026-12-02
- **Branch**: `next-wave/w13-l1-x9-remote-fabric` (base: `02c0c3ba4`)
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l1-kernel-pass2`
- **Exclusive Scope**: `apps/tether/src/{remote_display.rs,remote_audio.rs,render_offload.rs,main.rs}`, `docs/handoff/ledger/2026-12-02-w13-l1-x9-remote-fabric.md`

## Implemented Changes

### 1. X9 Remote Display Protocol (`apps/tether/src/remote_display.rs`)
- `#![no_std]` + `alloc`, zero-panic tile-based remote display codec and input framer wired into `apps/tether/src/main.rs`:
  - **Tile Damage-Rect Detector** (`TileDamageDetector`, `detect_dirty_tiles`, `bounding_damage_rect`): supports `16x16` (`TileSize::Tile16`) and `32x32` (`TileSize::Tile32`) grids including non-aligned edge tiles.
  - **RLE + Delta-XOR RGBA8888 Tile Codec** (`encode_damage_frame`, `decode_damage_frame`, `rle_encode_rgba`, `rle_decode_rgba`): 20-byte `SXRD` header + per-tile delta-XOR RLE payload, optional quality-driven channel quantization (strictly lossless at quality 90..=100), and `SXP9` frame wrapping (`encode_sxp_damage_frame` / `decode_sxp_damage_frame`).
  - **Adaptive Quality/Bandwidth Governor** (`BandwidthGovernor`): integer-only EWMA bitrate/RTT tracker that steps down quality, FPS, and switches to `32x32` tiles under congestion/loss and smoothly recovers on clean links.
  - **Pointer/Keyboard Input Wire Framing** (`RemoteInputEvent`, `encode_input_event`, `decode_input_event`): 24-byte `SXIN` header + optional UTF-8 text payload with FNV-1a integrity check covering `PointerMove`, `PointerButton`, `PointerScroll`, `KeyDown`, `KeyUp`, and `TextUtf8`.

### 2. Low-Latency Remote Audio Transport (`apps/tether/src/remote_audio.rs`)
- `#![no_std]` + `alloc`, zero-panic remote audio codec and playout engine:
  - **IMA-ADPCM 4:1 Stereo Codec** (`encode_adpcm_frame`, `decode_adpcm_frame`, `AdpcmStereoState`): canonical 89-entry step table and 16-entry index table packing 4-byte stereo PCM16 sample pairs into 1-byte nibble pairs with an 8-byte self-contained per-frame state header for packet-loss resilience.
  - **RTP-Lite Packet Framing** (`RtpLiteHeader`, `RtpLitePacket`): 16-byte `XA` header carrying wrapping sequence number, sample rate, sample timestamp, flags (`ADPCM | SILENCE | MARKER`), payload length, and 16-bit folded FNV-1a checksum.
  - **Adaptive Jitter Buffer with PLC** (`JitterBuffer`, `JitterBufferConfig`): out-of-order sequence reordering (including pre-prime earliest-seq pull-back), duplicate/late packet rejection, RFC 3550-style EWMA jitter depth adaptation, and progressive fade/repeat Packet-Loss Concealment (`75% -> 50% -> 25% -> 0%` with tail taper).

### 3. Distributed Splicy/Polyamour Render-Offload RPC (`apps/tether/src/render_offload.rs`)
- `#![no_std]` + `alloc`, zero-panic distributed render coordinator over X9:
  - **Job Manifest** (`RenderJobSpec`): 76-byte `SXRO` wire codec + `SXP9` frame wrapper supporting `RenderEngine::{Splicy, Polyamour}` and `DigestAlgorithm::{Fnv1a64, Sha256, Both}`.
  - **Pure-Rust `#![no_std]` SHA-256 + FNV-1a Verification** (`sha256`, `ChunkDigest`): FIPS 180-4 SHA-256 and 64-bit FNV-1a verification rejecting tampered/corrupted chunk outputs.
  - **Work-Stealing Dispatcher & Worker Failover** (`OffloadScheduler`): FIFO pending dispatch, idle-worker work-stealing from overloaded/slow workers, heartbeat timeout reaping (`reap_stale_workers`) with retry/failover reassignment, and fixed-point `JobProgress` aggregation.

### 4. Tether Module Wiring (`apps/tether/src/main.rs`)
- Mounted `#[allow(dead_code)] pub mod remote_display;`, `#[allow(dead_code)] pub mod remote_audio;`, and `#[allow(dead_code)] pub mod render_offload;` alongside `pub mod x9_proto;`.

## Verification

| Check | Result |
| --- | --- |
| `rustc --edition=2021 --test apps/tether/src/x9_proto.rs` | PASS (6/6 tests) |
| `rustc --edition=2021 --test apps/tether/src/remote_display.rs` | PASS (4 new + 6 x9_proto = 10/10 tests) |
| `rustc --edition=2021 --test apps/tether/src/remote_audio.rs` | PASS (3 new + 6 x9_proto = 9/9 tests) |
| `rustc --edition=2021 --test apps/tether/src/render_offload.rs` | PASS (3 new + 6 x9_proto = 9/9 tests) |
| `cargo check --target x86_64-sex.json -Z build-std=core,alloc -Z build-std-features=compiler-builtins-mem -p tether` | PASS (0 warnings in `tether`) |
