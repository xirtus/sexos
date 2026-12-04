# Voice, sex-speech, sex-voice: speech modules from the megawave branch

Ported from `backup/megawave/integrated` (fork point `236e25a3`) as a diff onto master. All of it is
`no_std` + `alloc` library code; nothing calls it yet.

## What came over (module: wave, commit)

- `apps/voice` becomes a library plus the program: `Cargo.toml` gets a `sexos` feature (default,
  so the image build is unchanged) that brings in `sex-pdx`/`sex-app` and makes the library
  `no_std`; the `voice` binary requires it. That lets the library's tests run on the host with
  `--no-default-features`.
  - `ptt_router` Push-to-Talk controller, VAD and intent router: wave 10, `0c46e647`
  - `vad_stream` streaming VAD with pre-roll, `spectral_denoise` STFT Wiener denoiser:
    wave 15, `088bb13b`
  - `live_dictation` dictation pipeline and command parser: wave 21, `625459d0`
- `crates/sex-voice`: `phoneme_g2p` text normalisation and G2P, `tts_synthesizer` prosody and
  formant synthesiser: wave 26, `7dd8e388`
- `crates/sex-speech`: `mel_spectrogram` Whisper log-Mel front end, `whisper_decoder` greedy/beam
  token decoder (it decodes token scores it is given; there is no model) and speaker clustering;
  `csrc/macos_compat/endian.h` and the `build.rs` line that adds it on macOS hosts: wave 26,
  `ed3ebf25`

## Left out

- `apps/voice/src/main.rs` wiring (wave 10): an Esc handler and a Ctrl+R binding that only
  showed "Routed to <app>." without routing anything. It changes the program's keys, so it
  should come with real routing and be checked on the x17.
- Fuzz target `fuzz_speech_tts_ai_guard`: it also needs the AI guard crate and Splicy's
  `local_ai_captions` (other slices).

## Review fixes

- `mel_spectrogram`: Whisper's 400-point transform (direct DFT with a twiddle table; 201 bins)
  and filters built on those bins, instead of a zero-padded 512-point FFT; Whisper's scaling
  (clip to `max - 8`, then `(x + 4) / 4`, silence -> -1.5) instead of peak-relative `[-1, 1]`.
- `ptt_router`: speech, silence and timeout durations are counted in samples, so the 30 s
  timeout no longer stretches when frames aren't whole milliseconds.

## Reworded

- `apps/voice/src/lib.rs` and `ptt_router.rs`: "OS-wide Push-to-Talk" -> "Push-to-Talk", and the
  library doc says the program and the Shell don't use it yet.

## Tests run

- `cargo test --locked -p sex-voice -p sex-speech` (as CI): pass (sex-speech 7, sex-voice 11 unit
  tests, plus the existing integration tests).
- `python3 -m unittest discover -s crates/sex-voice/adapters -p 'test_*.py'`: OK.
- `cargo test --locked -p sex-pdx --test speech_voice`: pass.
- `cargo test --locked -p voice --no-default-features`: 30 passed.
- Release build of `voice` for `x86_64-sex-app.json` (as `sexos_build_spec.toml` does): builds,
  `scripts/key_bytes.py` clean. Release build of `whisper-voice` (the other `sex-speech` user) for
  `x86_64-sex-std.json`: builds.
