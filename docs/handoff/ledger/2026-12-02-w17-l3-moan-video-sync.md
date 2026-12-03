# Wave 17, Lane 3 — Moan SMPTE Timecode Sync & Splicy Stem Exchange

- **Branch**: `next-wave/w17-l3-moan-video-sync`
- **Exclusive write scope**: `apps/moan/src/smpte_sync.rs`, `apps/moan/src/stem_exchange.rs`, `apps/moan/src/lib.rs`, `docs/handoff/ledger/2026-12-02-w17-l3-moan-video-sync.md`
- **Status**: COMPLETE

---

## 1. Exact SMPTE 12M Timecode Engine & PLL Chase-Sync (`apps/moan/src/smpte_sync.rs`)

- Implemented `#![no_std]` + `alloc` SMPTE 12M engine covering `FrameRate::{Fps23976, Fps24, Fps25, Fps2997Drop, Fps2997NonDrop, Fps30, Fps60}` with exact rational `(num, den)` rates, canonical `HH:MM:SS;FF` / `HH:MM:SS:FF` formatting and parsing, and strict dropped-frame validation (`00:01:00;00` / `;01` rejected).
- Implemented exact `SmpteTimecode::to_frame_number` / `from_frame_number` bijection for 29.97 drop-frame (dropping frames 0 & 1 at every minute boundary except every 10th minute, verified exhaustively across all 107,892 frames of hour 1) and `u128` rational sample-accurate audio-frame <-> timecode conversion (`to_audio_sample`, `from_audio_sample`, `from_audio_sample_with_offset`).
- Implemented `SmpteChaseLock`, a critically damped second-order PI Phase-Locked Loop drift corrector (`ChaseLockConfig`, `ChaseLockState::{Freewheeling, Acquiring, Locked}`, `ChaseCorrection`) with bounded varispeed pull and hard jam-sync acquisition on large transport seeks.

---

## 2. `SXST` v1 Splicy Stem-Pack Importer & Loudness-Normalized Exporter (`apps/moan/src/stem_exchange.rs`)

- Implemented `#![no_std]` + `alloc` `SXST` v1 multi-stem session container (`MoanStemSession`, `StemTrack`, `StemRole`, `TimelineMarker`, `LoudnessStandard::{YouTubeNeg14, BroadcastNeg23, AppleNeg16, Custom(f32)}`) with full binary encode/import (`encode_sxst`, `import_sxst`) and structured manifest output (`SxstManifest::to_manifest_text`).
- Reused `crate::spectral_fft::LufsMeter` (ITU-R BS.1770-4 dual-gated integrated LUFS + 4x oversampled true-peak) inside `export_mastered_sxst` to apply integrated loudness gain normalization, stereo-linked ceiling limiting (instant attack / 50 ms smooth release), and 4x true-peak ceiling verification (`-1.0 dBTP` default) while preserving SMPTE start timecode, frame rate, sample rate, and markers verbatim for zero-friction return to Splicy.

---

## 3. Exports & Verification

- Exported `pub mod smpte_sync;` and `pub mod stem_exchange;` in `apps/moan/src/lib.rs`.
- `cargo test --locked --no-default-features -p moan --lib`: **61 passed, 0 failed, 0 new warnings** (10 new unit tests: 6 in `smpte_sync` covering 29.97 DF rollover, exhaustive first-hour bijection, parse/format, sample-accurate round-trip across all 7 frame rates & 3 sample rates, PLL convergence on phase offset + 250 ppm clock drift, and jam-sync seek; 4 in `stem_exchange` covering `SXST` v1 round-trip, YouTube `-14` / Broadcast `-23` / Apple `-16` / Custom `-18.5` LUFS mastering, ceiling limiter transient safety, and malformed input rejection).
- `cargo check --locked --no-default-features -p moan`: **PASS** (`#![no_std]` + `alloc`, 0 warnings).
