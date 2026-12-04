# Moan: synth, MIDI, effects, mastering and session modules from the megawave branch

Ported from `backup/megawave/integrated` (fork point `236e25a3`) as a diff onto master. All of it is
`no_std` + `alloc` library code in `apps/moan/src`, exported from `lib.rs`; the Moan program does not
call it yet.

## What came over (module: wave, commit)

- `audio_graph` latency-compensated audio graph: wave 7, `c3237f17`
- `midi_ops` quantise, swing and transpose: wave 8, `b851657a`
- `synth_engine` PolyBLEP synth, `automation_fx` automation lanes and FX rack: wave 9, `78bfff61`
- `time_stretch` WSOLA stretch and pitch shift, `stem_freeze` content-hashed freeze cache:
  wave 10, `f1a098af`
- `sampler_slicer`, `midi_learn` (CC learn and sidechain routing): wave 11, `9496de62`
- `spectral_fft` FFT analyser and BS.1770 loudness meter, `conv_reverb` partitioned convolution:
  wave 14, `648ee371`
- `arpeggiator`, `midi_humanize`: wave 15, `46aec2e3`
- `smpte_sync` SMPTE chase sync, `stem_exchange` (SXST v1): wave 17, `314f919a`
- `mastering_chain`, `project_template`: wave 18, `0d704ec5`
- `studio_pipeline` (`MoanStudioSession`): wave 21, `77d6bac7`
- `wavetable_fm`, `session_launcher`: wave 28, `29e2d157`
- `synth_session_ui`: wave 35, `ecafe60f`
- Fuzz target `fuzz_moan_spectral_reverb`, its `[[bin]]` entry and a `moan` dependency in
  `fuzz/Cargo.toml`.

## Left out

- `apps/moan-studio`: its `Cargo.toml` change is held for #973, and the matching `extras.rs` change
  (load Geist from `/system/fonts` at run time instead of embedding it) only makes sense with it.
- Fuzz targets that also need other lanes' megawave modules: `fuzz_interop_bridges` (sex-web),
  `fuzz_splicy_polyamour_studio`, `fuzz_color_subd_wavetable_pdf`, `fuzz_studio_office_tether_ui`
  (Splicy, Polyamour, office, Tether).

## Review fixes

- `mastering_chain`: the limiter's true-peak detector is now the band-limited 4x polyphase FIR
  that `LufsMeter` uses (BS.1770 style), aligned with the lookahead, instead of Catmull-Rom; a
  test measures output true peak with `LufsMeter` (a 12 kHz sine at 1.2 used to come out at
  +0.18 dBTP with a -1 dBTP ceiling).
- `studio_pipeline`: a groove/jitter shift on a note-on moves its note-off too (no stuck
  voices); an SXST import at another sample rate retunes the Sampler and keeps its zones.
- `session_launcher`: an immediate launch, stop or scene launch cancels the track's queued
  action and its queued visuals.

## Reworded

- `project_template.rs`: "five production-ready templates" -> "five session templates";
  "House production template" -> "House template".
- `studio_pipeline.rs`: "end-to-end production and video-scoring session" -> "end-to-end
  recording, mixing and video-scoring session".

## Tests run

- `cargo test --locked -p moan --no-default-features` (as CI): all pass.
- `scripts/tests/test_moan_plugin_memory.py`, `test_moan_plugin_result_retry.py`: pass.
- `fuzz_moan_spectral_reverb` compiles against this tree (scratch crate with `libfuzzer-sys`).
- Release build of `moan` for `x86_64-sex-app.json` with FFmpeg built (as `sexos_build_spec.toml`
  does): builds, 14 MB; `scripts/key_bytes.py` is clean at layout seed 1 (the builder retries seeds).
