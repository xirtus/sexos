# Wave 24, Lane 3 — Pure-Rust AV1 OBU, VP9 Superframe & RFC 6716 Opus Codec Parser

- **Branch**: `next-wave/w24-l3-codecs-av1-opus`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l3-sexdisplay-simd`
- **Scope**: `crates/sex-codecs/`

## Summary of Changes

1. **AV1 OBU & VP9 Superframe Parser (`crates/sex-codecs/src/av1_obu_parser.rs`)**:
   - Pure `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, zero-panic MSB-first `BitReader` (with checked `read_bit`, `read_bits`, `skip_bits`, `read_uvlc`).
   - AV1 LEB128 codec (`decode_leb128` / `encode_leb128`, enforcing AV1 §4.10.5 8-byte / `u32::MAX` limits).
   - OBU header & low-overhead stream parser (`parse_obu_header`, `parse_obu_stream`, `ObuHeader`, `ObuExtensionHeader`, `ObuUnit`, `ObuType::{SequenceHeader, TemporalDelimiter, FrameHeader, TileGroup, Metadata, Frame, RedundantFrameHeader, TileList, Padding, Reserved}`).
   - Full `Av1SequenceHeader` (`parse_sequence_header`) decoding `seq_profile`, operating points, `max_frame_width`/`max_frame_height`, bit depth (`8`/`10`/`12`), and CICP `Av1ColorConfig` (BT.709, BT.2020, PQ HDR10 / SMPTE ST 2084, HLG / ARIB STD-B67, chroma subsampling & sample position).
   - `Av1FrameHeader` (`parse_frame_header`, `inspect_av1_stream`) for `show_existing_frame`, `Av1FrameType`, and keyframe detection.
   - VP9 Annex B superframe index splitter (`parse_vp9_superframe`, `Vp9Superframe`) plus VP9 uncompressed header keyframe probe (`vp9_frame_is_keyframe`).

2. **RFC 6716 Opus Packet & RFC 7845 Ogg/WebM Header Parser (`crates/sex-codecs/src/opus_frame_decode.rs`)**:
   - Pure `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, zero-panic RFC 6716 parser (`parse_opus_packet`, `OpusPacket`, `OpusToc`, `OpusMode::{SilkOnly, Hybrid, CeltOnly}`, `OpusBandwidth::{Narrowband..Fullband}`, `2.5..=60 ms` frame durations, stereo flag).
   - Full support for RFC 6716 §3.2 frame-packing codes `0..=3` (1 frame, 2 equal CBR frames, 2 VBR frames, arbitrary `1..=48` CBR/VBR frames with 120 ms cap and multi-byte 255-chain padding).
   - RFC 7845 `OpusHead` (`parse_opus_head` + `to_bytes` + Q7.8 gain) and `OpusTags` (`parse_opus_tags` with bounded allocation limits) parsers.
   - `OpusTimingCalculator` tracking 48 kHz granule position, `pre_skip` trimming, and output PCM frame counts/durations.
   - Wired cleanly into `webcodecs_api::AudioDecoder` (`audio_decoder_config_from_opus_head`, `configure_audio_decoder_from_opus_head`, and native Opus packet + `OpusHead` `pre_skip` timing inside `AudioDecoder::configure()` / `AudioDecoder::step()`).

3. **Crate Exports (`crates/sex-codecs/src/lib.rs`, `crates/sex-codecs/src/webcodecs_api.rs`)**:
   - Exported `pub mod av1_obu_parser;` and `pub mod opus_frame_decode;`.
   - Wired `AudioDecoder` to parse RFC 6716 Opus chunks and apply `OpusHead` `pre_skip` timing when configured for `"opus"` / `"Opus"`.

## Verification

- `cargo check --locked -p sex-codecs --no-default-features`: **PASS** (0 new warnings; `#![no_std]` + `alloc` clean).
- `cargo test --locked -p sex-codecs`:
  - **Unit tests (`src/lib.rs`)**: `21 passed; 0 failed` (5 new `av1_obu_parser::tests`, 5 new `opus_frame_decode::tests`, 6 existing `mp4_fmp4_demux::tests`, 5 existing `webcodecs_api::tests`).
  - **Integration tests (8 suites)**: `22 passed; 0 failed`.
  - **Total**: **43 passed; 0 failed; 0 ignored** (0 new compiler warnings).
