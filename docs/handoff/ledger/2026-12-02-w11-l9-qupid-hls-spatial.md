# Wave 11, Lane 9 — Qupid HLS/DASH Adaptive Streaming & Binaural Spatial Audio

- **Branch**: `next-wave/w11-l9-qupid-hls-spatial`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l9-kvm-scoreboard`
- **Write Scope**: `apps/play/src/{hls_dash.rs,spatial_audio.rs,main.rs}`, `docs/handoff/ledger/2026-12-02-w11-l9-qupid-hls-spatial.md`

## Summary of Changes

1. **HLS `.m3u8` & DASH `.mpd` Parser + ABR Selector (`apps/play/src/hls_dash.rs`)**:
   - Pure `#![no_std]` + `alloc` HLS parser (`parse_hls`) supporting master and media playlists: `#EXT-X-STREAM-INF` (`BANDWIDTH`, `AVERAGE-BANDWIDTH`, `CODECS`, `RESOLUTION`, `FRAME-RATE`, `AUDIO`), `#EXTINF`, `#EXT-X-TARGETDURATION`, `#EXT-X-MEDIA-SEQUENCE`, `#EXT-X-ENDLIST`, `#EXT-X-BYTERANGE` (including RFC 8216 implicit offset carry-over), `#EXT-X-MAP`, `#EXT-X-DISCONTINUITY`, and relative URI resolution (`resolve_uri`).
   - Pure `#![no_std]` + `alloc` DASH `.mpd` parser (`parse_mpd`) supporting `<MPD>`, `<Period>`, `<AdaptationSet>`, `<Representation>` (bandwidth, codecs, resolution, mimeType, frameRate, audioSamplingRate), `<SegmentTemplate>` inheritance, `<SegmentTimeline>` expansion, ISO-8601 duration parsing, and `$RepresentationID$` / `$Number%0Nd$` / `$Time$` / `$Bandwidth$` template resolution.
   - Adaptive Bitrate controller (`AbrController`) with EWMA throughput estimator, safety headroom factor, critical/low buffer safety floors (`panic_buffer_ms`, `min_buffer_ms`), upswitch hysteresis + cooldown streak, and optional viewport cap.
   - Bounded allocation & malformed-manifest rejection (`MAX_MANIFEST_BYTES`, `MAX_VARIANTS`, `MAX_SEGMENTS`, `MAX_URI_LEN`).
   - Added 5 host unit tests covering HLS master parsing, HLS media/byterange/map parsing, DASH MPD/timeline/template parsing, ABR upswitch hysteresis & downswitch/buffer panic, and malformed manifest safety.

2. **5.1 / 7.1 Binaural Spatial Audio & Headphone Crossfeed (`apps/play/src/spatial_audio.rs`)**:
   - Pure `#![no_std]`, zero-allocation `SpatialDownmixer` supporting `Stereo`, `Surround51` (FL, FR, FC, LFE, BL, BR), and `Surround71` (+ SL, SR).
   - Per-speaker Woodworth spherical-head Interaural Time Difference (ITD) via fractional linear-interpolated short delay lines (`ShortDelayLine`), Interaural Level Difference (ILD), and head-shadow / rear-pinna single-pole low-pass filters (`OnePoleLpf`).
   - Configurable Bauer-style headphone crossfeed (`BauerCrossfeed` with `Off`, `Default`, `Cmoy`, `JanMeier`, and `Custom` presets) for stereo playback.
   - Dedicated LFE single-pole low-pass filter (120 Hz default) and smooth `tanh`-based soft-clip output limiter (`soft_clip`) using pure-`core` math helpers.
   - Added 5 host unit tests covering 5.1 ITD/ILD localization, 7.1 side symmetry & center energy balance, LFE low-pass attenuation & soft-clip limiting, Bauer crossfeed low-vs-high frequency response, and interleaved batch processing.

3. **Module Wiring (`apps/play/src/main.rs`)**:
   - Wired `mod hls_dash;` and `mod spatial_audio;`.

## Verification Results

- `rustc --test --edition 2021 apps/play/src/hls_dash.rs`: **PASS** (5/5 passed, 0 failed, 0 warnings)
- `rustc --test --edition 2021 apps/play/src/spatial_audio.rs`: **PASS** (5/5 passed, 0 failed, 0 warnings)
- `cargo check --manifest-path apps/play/Cargo.toml --target x86_64-sex-app.json -Z build-std=core,alloc -Z build-std-features=compiler-builtins-mem -Z json-target-spec`: **PASS** (0 new warnings)
