# 2026-12-02 Wave 20 Lane 7 — W3C WebCodecs & ISO-BMFF/fMP4 Streaming Demuxer

- **Branch**: `next-wave/w20-l7-webcodecs-demux`
- **Worktree**: `.worktrees/next-wave/l7-browser-creative`
- **Role**: W20-L7 (W3C WebCodecs & ISO-BMFF/fMP4 Streaming Demuxer Engineer)

## Summary of Changes

1. **`crates/sex-codecs/src/mp4_fmp4_demux.rs`** (`#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`):
   - Added zero-panic ISO-BMFF / fMP4 box header parser (`Mp4BoxHeader`, `parse_box_header`) handling 32-bit `size`, 64-bit `largesize` (`size == 1`), `size == 0` EOF-bounded boxes, and `uuid` extended headers with strict checked arithmetic.
   - Added streaming `Fmp4Demuxer` parsing `ftyp`, `moov` (`mvhd`, `trak`/`tkhd`/`mdia`/`mdhd`/`hdlr`/`minf`/`stbl`/`stsd`, `mvex`/`trex`), and fragmented `moof` (`mfhd`, `traf`/`tfhd`/`tfdt`/`trun`) + `mdat` sample extraction into `TrackInitInfo` and `MediaSample`.
   - Recognizes codec FourCCs `av01`, `vp09`, `avc1`, `hev1`/`hvc1`, `mp4a`, and `Opus` (plus codec config extradata boxes `av1C`, `vpcC`, `avcC`, `hvcC`, `esds`, `dOps`) and enforces bounded buffer/sample quotas and strict `mdat` offset validation.

2. **`crates/sex-codecs/src/webcodecs_api.rs`** (`#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`):
   - Added W3C WebCodecs state machine (`VideoDecoder`, `AudioDecoder`, `CodecState::{Unconfigured, Configured, Closed}`, `EncodedVideoChunk`, `VideoFrame`, `VideoDecoderConfig`, `EncodedAudioChunk`, `AudioData`, `AudioDecoderConfig`).
   - Enforces keyframe-first decode after `configure()`, `reset()`, and `flush()`, bounded decode queue backpressure (`decode_queue_size` vs `max_decode_queue_size`), configurable B-frame PTS reordering window, and `flush()` / `reset()` / `close()` lifecycle semantics.
   - Added `EncodedVideoChunk::from_media_sample` and `EncodedAudioChunk::from_media_sample` bridges from `Fmp4Demuxer`.

3. **`crates/sex-codecs/src/lib.rs`**:
   - Exported `pub mod mp4_fmp4_demux;` and `pub mod webcodecs_api;`.

4. **Unit Tests (11 new tests)**:
   - `mp4_fmp4_demux::tests` (6): synthetic `ftyp+moov+moof+mdat` streaming demux, all target codec FourCCs, 64-bit `largesize`, truncated/malformed box and invalid `mdat` offset rejection, `moof`-before-`moov` / orphan `moof` rejection, and exhaustive prefix-truncation zero-panic sweep.
   - `webcodecs_api::tests` (5): keyframe-first enforcement across `configure`/`flush`/`reset`/`close`, B-frame PTS reordering window + flush, bounded decode queue backpressure + `VideoFrame::close()`, `AudioDecoder` lifecycle/backpressure, and `MediaSample` -> `VideoDecoder` B-frame pipeline.

## Verification

- `cargo check --locked -p sex-codecs --no-default-features` -> **PASS** (0 new warnings; pure `#![no_std]` + `alloc`)
- `cargo test --locked -p sex-codecs` -> **33 passed, 0 failed** (11 new unit tests + 22 existing integration tests, 0 new warnings)
