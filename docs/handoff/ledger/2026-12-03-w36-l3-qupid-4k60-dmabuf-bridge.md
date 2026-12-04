# Wave 36 Lane 3 — Qupid 4K60 HDR10 Zero-Copy DMA-BUF Cinema Pipeline

- **Date**: 2026-12-03
- **Lane**: `W36-L3`
- **Branch**: `next-wave/w36-l3-qupid-4k60-dmabuf-bridge`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l3-sexdisplay-simd`
- **Status**: COMPLETE (0 warnings, 100% PASS)

## Summary

Implemented the **Qupid 4K60 HDR10 Zero-Copy DMA-BUF Cinema Pipeline** (`apps/play/src/dmabuf_4k60_bridge.rs`) and wired `pub mod dmabuf_4k60_bridge;` into `apps/play/src/main.rs` under strict `#![no_std]` + `alloc` and `#![forbid(unsafe_code)]`.

## Key Components Delivered

1. **`QupidCinemaPipeline` (`SXCH` Ingestion & End-to-End Orchestration)**:
   - Ingests raw Kaleidoscope `SXCH` v1 handoff packets via `QupidCinemaPipeline::ingest_sxch_bytes` (delegating FNV-1a checksum, HTTP(S) scheme, and origin-scoped security validation to `cinema_receiver::QupidCinemaSession`) or hydrates directly from `from_cinema_session`.
   - Manages live playback state: pause/resume, `playback_rate_milli` speed scaling, microsecond `seek_pts_us` with DMA-BUF queue flush, and live display hotplug updates (`set_display_capabilities`).

2. **`CinemaFrameQueue` & Zero-Copy DMA-BUF Descriptors (`P010Hdr10` / `Nv12` / `Rgba8`)**:
   - Bounded FIFO presentation ring (`1..=16` slots, default `8`) that enforces backpressure (`CinemaPipelineError::QueueFull`) without silently overwriting unpresented DMA-BUF handles.
   - Strict `DmaBufFrameDescriptor::validate()` checks: non-zero DMA-BUF handle, dimension bounds (`<= 7680x4320`), even width/height for 4:2:0 subsampled formats (`P010Hdr10`, `Nv12`), stride minimums & byte alignment (`2B` for `P010Hdr10`, `4B` for `Rgba8`), non-overlapping Y/UV plane offsets, and backing `buffer_size_bytes`.

3. **60 / 120 / 240 Hz VSync A/V Sync Pacing (`VSyncRefreshRate` & `VSyncAction`)**:
   - `step_vsync(vsync_wall_us, audio_clock_pts_us)` drives exact A/V sync against the audio master clock (or rate-scaled internal clock), emitting `Present`, `HoldEarly` (4:1 VBlank cadence at 240 Hz for 60 fps cinema), `DropLate` (drops stale frames behind `-late_drop_threshold_us` and presents the next on-time frame if ready), or `Idle`.

4. **`Hdr10ToneMapMode` & HDR10 -> SDR Fallback**:
   - `DisplayCapabilities::resolve_tonemap_mode()` selects `Passthrough` on HDR10 displays, falls back to `Bt2390Eetf` / `HableFilmic` / `Reinhard` on SDR monitors (never passing raw PQ/BT.2020 to SDR displays), and uses `SdrBypass` for SDR frames.
   - Includes deterministic integer `tonemap_nits_to_sdr_u8()` luminance roll-off helper (`+soft-float` safe).

5. **Subtitle Cue Synchronization & Spatial 5.1 / 7.1 Audio Channel Mapping**:
   - `SubtitleSyncState` & `SubtitleCue`: sorted, bounded cue table with binary-search `[start_pts_us, end_pts_us)` lookup at active PTS and enable/disable toggle.
   - `SpatialAudioChannelMap` & `SpatialAudioLayout`: SMPTE / ITU-R speaker ordering and HDMI/WAVEFORMATEXTENSIBLE channel bitmasks (`Stereo` 2ch `0x03`, `Surround51` 6ch `0x3F`, `Surround71` 8ch `0xFF`) synchronized from the `SXCH` session's `SpatialDownmixer` with headphone-binaural vs. discrete eARC passthrough toggle.

6. **Telemetry (`CinemaTelemetry`) & Seamless Browser Handback (`CinemaHandbackState`)**:
   - Tracks enqueued/presented/dropped/held frame counts, HDR10 passthrough vs. tone-mapped counts, queue depth/high-water mark, and signed/max-abs A/V drift.
   - `return_to_browser_pts_us()` and `exit_to_browser()` flush remaining queued DMA-BUF descriptors for clean fence release and emit exact microsecond/millisecond resume coordinates, track bindings, and security origin back to Kaleidoscope.

## Files Modified

- `apps/play/src/dmabuf_4k60_bridge.rs` (new, `#![forbid(unsafe_code)]`, 8 unit tests)
- `apps/play/src/main.rs` (wired `pub mod dmabuf_4k60_bridge;`)
- `docs/handoff/ledger/2026-12-03-w36-l3-qupid-4k60-dmabuf-bridge.md` (this ledger)

## Verification Results

1. **Standalone Unit Tests (`-D warnings`)**:
   ```
   rustc --edition=2021 --test -D warnings apps/play/src/dmabuf_4k60_bridge.rs -o /tmp/w36_l3_test && /tmp/w36_l3_test
   ```
   - **PASS**: `26 passed; 0 failed; 0 ignored` (8 new `dmabuf_4k60_bridge::tests::*` tests + 18 `cinema_receiver` / `hls_dash` / `spatial_audio` tests), 0 warnings.
2. **SexOS App Target Check (`#![no_std]` + `alloc`, `x86_64-sex-app.json`)**:
   ```
   cargo check -p play --target x86_64-sex-app.json -Z build-std=core,alloc -Z build-std-features=compiler-builtins-mem -Z json-target-spec
   ```
   - **PASS**: Exit code 0, 0 warnings in `apps/play/src/dmabuf_4k60_bridge.rs` and `apps/play/src/main.rs`.
