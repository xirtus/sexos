# Wave 17, Lane 1 — Polyamour ↔ Splicy 3D Motion Graphics Bridge

- **Branch**: `next-wave/w17-l1-polyamour-splicy-bridge`
- **Exclusive write scope**: `apps/polyamour/src/motion_export.rs`, `apps/polyamour/src/render_pass_exr.rs`, `apps/polyamour/src/lib.rs`, `docs/handoff/ledger/2026-12-02-w17-l1-polyamour-splicy-bridge.md`
- **Status**: COMPLETE

---

## 1. `SXMG` v1 Motion-Graphics Bundle (`apps/polyamour/src/motion_export.rs`)

- Implemented the `SXMG` v1 little-endian binary exporter/parser (`MotionGraphicsBundle`, `CameraKeyframeTrack`, `CameraKeyframe`, `CameraSample`, `CameraInterp`, `LowerThirdTemplate`, `TextSlot`, `AccentSlot`, `LayerBlendHint`, `SxmgError`).
- Encodes 3D animated lower-thirds (`in_frames`, `hold_frames`, `out_frames`, title-safe margins, normalized anchor, blend hint), rational frame rate (`fps_num/fps_den`), resolution, premultiplied alpha flag, and live-editable parameterized text/accent slots (`apply_text_override` with `max_chars` clamping, `apply_accent_override`) for direct Splicy timeline drops.
- Implemented 6-DoF camera + frustum keyframe track evaluation (`CameraKeyframeTrack::evaluate`) supporting `Step`, `Linear`, and `Smoothstep` easing with shortest-arc quaternion SLERP and frustum near-plane half-extents calculation.
- Protected wire format with strict bounds-checked parsing, FNV-1a 32-bit trailing checksum verification, and rejection of truncated buffers, invalid magic/version/enum tags, and trailing garbage.

---

## 2. Multi-Channel Render-Pass Packer & Z-Depth Compositor (`apps/polyamour/src/render_pass_exr.rs`)

- Implemented `RenderPassStack` supporting `BeautyRgba`, `DepthZ`, `NormalWorld`, `CryptomatteId`, and `MotionVector2D` AOV channels, with IEEE-754 software `f16` (`f32_to_f16` / `f16_to_f32`) and `f32` packing.
- Implemented Cryptomatte object-ID hashing (`CryptoHashAlgo::MurmurHash3` and `CryptoHashAlgo::Fnv1a32`) with Cryptomatte-spec NaN/Inf/subnormal exponent remapping (`hash_to_cryptomatte_f32`), manifest tracking, and single/multi-object matte extraction (`extract_cryptomatte_matte`, `extract_cryptomatte_matte_multi`).
- Implemented compact lossless planar byte-shuffle + wrapping delta + PackBits RLE codec (`compress_rle_delta` / `decompress_rle_delta`) for `SXRP` v1 pass serialization, preserving exact `f32` precision for `DepthZ` and `CryptomatteId` while optionally packing color/normal/motion passes in `HalfF16`.
- Implemented Z-depth premultiplied alpha-over compositors (`composite_z_alpha_over` and multi-layer `composite_z_stack`) sorting per-pixel samples front-to-back by linear Z depth with deterministic tie-breaking.

---

## 3. Exports & Verification

- Exported `pub mod motion_export;` and `pub mod render_pass_exr;` in `apps/polyamour/src/lib.rs`.
- `cargo test --locked -p polyamour --lib`: **264 passed, 0 failed, 1 ignored, 0 new warnings** (including 11 new unit tests: 6 in `motion_export` covering `SXMG` v1 round-trip, camera interpolation/SLERP, live slot overrides, and exhaustive prefix truncation/tamper rejection; 5 in `render_pass_exr` covering `f16` round-trip, MurmurHash3/FNV-1a Cryptomatte matte extraction, Z-depth compositing order, RLE+delta round-trip/compression, and exhaustive prefix truncation/corrupt RLE rejection).
