# Splicy: editing, colour, audio and delivery modules from the megawave branch

Ported from `backup/megawave/integrated` (fork point `236e25a3`) as a diff onto master. All of it is
`no_std` + `alloc` library code in `apps/splicy/src`, exported from `lib.rs`; the Splicy program
(`main.rs`) does not call it yet.

## What came over (module: wave, commit)

- compositor fast path (`blend_pixel_alpha`, tighter clip bounds): wave 1, `02db78f5`
- `waveform` peak mipmap cache: wave 2, `2d567da2`
- `proxy` proxy planner and frame-rate conformer: wave 3, `4c8dba5c`
- `color_grade` lift/gamma/gain grade, 1D LUT, histogram: wave 5, `6f62d788`
- `subtitles` SRT/WebVTT parse, write and QA: wave 6, `4ff97568`
- `render_dag` frame-key render cache and tile scheduler: wave 7, `c3237f17`
- `audio_duck` auto-ducker, LUFS and true-peak measurement: wave 8, `b851657a`
- `multicam`, `beat_voice`, `hdr_log`: wave 9, `868abfd6`
- `ai_index`, `ai_router`, `brand_style`, `shorts`, `editorial`: wave 9, `3f345786`
- `timeline_edit`, `keyframe_curves`: wave 11, `bea16224`
- `motion_track`, `dub_lipsync`: wave 14, `faa21234`
- `optical_retime`, `smart_ingest`: wave 15, `cabc363e`
- `stem_roundtrip` (SXST), `motion_import` (SXMG): wave 17, `6834544c`
- `export_presets`, `project_health`: wave 18, `d7c66f0b`
- `studio_pipeline` (`SplicyStudioSession`): wave 21, `71970b0b`
- `local_ai_captions` (caption layout from timed words, TextTiling chapters): wave 26, `8df83f42`
- `node_color_grade`, `video_scopes`: wave 28, `92ed861c`
- `studio_color_ui`: wave 35, `07c1c969`
- Fuzz targets `fuzz_splicy_proxy`, `fuzz_splicy_scarlet`, `fuzz_splicy_track_dub` and their
  `[[bin]]` entries plus a `splicy` dependency in `fuzz/Cargo.toml`.

## Left out

- Wave 37 font-pool change (`ccfdfabf`: `canvas.rs`, `view.rs`, `vu.rs`, `tests.rs`, `Cargo.toml`
  swapping `sex-office` for `sex-font`'s `SharedFontPool`): it needs the `sex-font` font-pool work,
  which is not on master. The compositor keeps `sex_office::mix`.
- `tests/bench_studio.rs` (wave 23, `af27ac1f`): a timing benchmark with wall-clock thresholds
  (for example under 20 µs per edit) that would be flaky on shared CI runners and takes about 45 s
  in a debug build.
- Fuzz targets that also need other lanes' megawave modules: `fuzz_splicy_timeline`,
  `fuzz_bookmarks_color`, `fuzz_session_subtitles` (sex-web), `fuzz_interop_bridges`,
  `fuzz_splicy_polyamour_studio`, `fuzz_color_subd_wavetable_pdf`, `fuzz_studio_office_tether_ui`
  (Moan, Polyamour, office and Tether), `fuzz_speech_tts_ai_guard` (sex-speech, sex-voice, AI guard).

## Reworded

- `editorial.rs`: "Editorial production tools" -> "Editorial tools".
- `studio_pipeline.rs`: "video production orchestrator" -> "video editing orchestrator".
- Removed two unused imports (`alloc::vec` in `dub_lipsync.rs`, `ToString` in `studio_color_ui.rs`)
  so the port adds no warnings.

## Tests run

- `cargo test --locked -p splicy --no-default-features` (what `scripts/splicy_host_gate.sh` runs):
  141 passed.
- Release build for `x86_64-sex-app.json` (the gate's second step): builds.
- The three fuzz targets compile against this tree (`cargo check` in a scratch crate with
  `libfuzzer-sys`; the `fuzz/` workspace itself doesn't resolve on the pinned nightly here because
  `filetime` 0.2.30 uses an unstable API).
