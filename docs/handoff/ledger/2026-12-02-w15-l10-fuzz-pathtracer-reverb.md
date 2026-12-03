# W15-L10 Handoff Ledger: Splicy Track/Dub & Moan Spectral/Reverb Fuzz Targets

- **Wave / Lane:** W15-L10
- **Branch:** `next-wave/w15-l10-fuzz-pathtracer-reverb`
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l10-fuzz-ota-hygiene`

## Summary of Changes

1. **Added `fuzz/fuzz_targets/fuzz_splicy_track_dub.rs`:**
   - Fuzzes `splicy::motion_track` (`rgba8_to_luma`, `LumaFrame::new`/`with_stride`, `get_clamped`, `sample_bilinear`, `PlanarTracker::init`/`track_frame`/`reset_template`, `parabolic_peak_offset`, `smooth_track_path` with `MovingAverage` and `Kalman2D`, `compute_stabilization_offsets`, `PinAttachment::resolve_boxes`).
   - Fuzzes `splicy::dub_lipsync` (`map_phoneme_to_viseme`, `PhonemeEvent` -> `VisemeCurve::from_phonemes`/`evaluate_at`, `align_dub_segment`, `DubProject` multi-language audio/subtitle track switching and removal).
2. **Added `fuzz/fuzz_targets/fuzz_moan_spectral_reverb.rs`:**
   - Fuzzes `moan::spectral_fft` (`fft_radix2`/`ifft_radix2` on valid and invalid sizes, `WindowKind` helpers, `SpectralAnalyzer`, `LufsMeter` momentary/short-term/integrated LUFS and 4x true-peak).
   - Fuzzes `moan::conv_reverb` (`generate_synthetic_ir`, `ConvReverb::new` & `from_custom_ir`, multi-partition FDL overlap-add `process_block`, `reset`).
   - Fuzzes `moan::sampler_slicer` (`detect_transients_mono`/`stereo`, `slice_beats_mono`/`stereo`, `Sampler::load_sliced_buffer`, multi-zone `OneShot`/`Forward` loops, choke groups, `render_block`/`render_block_additive`).
   - Fuzzes `moan::midi_learn` (`MidiLearnState` arm/capture/lookup/remove/reload across all `MappingCurve` variants, `SidechainMatrix` DAG cycle prevention and `process_key_block`).
3. **Registered dependencies, targets, and CI workflow:**
   - Added `moan = { path = "../apps/moan", default-features = false }` and both `[[bin]]` targets to `fuzz/Cargo.toml` (and updated `fuzz/Cargo.lock`).
   - Registered `fuzz_splicy_track_dub` and `fuzz_moan_spectral_reverb` in `.github/workflows/assurance.yml` (check & time-capped fuzz smoke loops, plus `apps/moan/**` path triggers), bringing CI fuzz bins from **35 → 37** (total seeded fuzz targets: **63/63**, **174** seed files).
4. **Added 8 corpus seed files (4 per target):**
   - `fuzz/seeds/fuzz_splicy_track_dub/`: `seed_motion_track_planar.bin`, `seed_dub_lipsync_visemes.bin`, `seed_motion_track_occlusion.bin`, `seed_combined_track_and_dub.bin`
   - `fuzz/seeds/fuzz_moan_spectral_reverb/`: `seed_spectral_fft_lufs.bin`, `seed_conv_reverb_fdl.bin`, `seed_sampler_slicer_choke.bin`, `seed_midi_learn_sidechain_combined.bin`

## Verification

- `cd fuzz && cargo check --locked`: **PASS** (0 errors, 0 warnings in `sexos-fuzz`).
- `.github/workflows/assurance.yml` YAML validation (`ruby -ryaml`): **PASS** (valid YAML, 6 jobs).
- `python3 scripts/tests/test_competitive_matrix.py`: **PASS** (6/6 tests OK; `ci_fuzz_bin_count=37`, `total_fuzz_targets=63`, `seeded_fuzz_targets=63`, `total_seed_files=174`).
