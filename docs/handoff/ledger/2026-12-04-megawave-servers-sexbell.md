# Megawave port: servers/sexbell DSP modules (standalone)

2026-12-04. From Gemini's `backup/megawave/integrated` branch (fork point
`236e25a3`), applied as a diff onto master. Servers phase, part (a): new
modules only; Bell's live mix (`sound.rs`) is unchanged by this PR.

What came over (new files, `mod` lines in `main.rs` with `allow(dead_code)`):
- `dsp.rs`: Q15 gain ramp, per-stream peak/RMS meter, SPSC PCM ring,
  de-click fade, limiter packing (waves 1-2, `61a3c115f`, `3606be799`).
- `eq.rs`: Q14 3-band EQ and balance (`2bf2b4626`).
- `routing.rs`: output failover router with per-device volume memory
  (`7a78f981c`).
- `convolver.rs`, `compressor_bus.rs`: FIR convolver and 2-band master bus
  compressor (`8440e2971`).
- `audio_pipeline.rs`: the pipeline that strings them together (`24be946b2`),
  which also includes `webrtc_voice_bridge.rs` (wave 36, `fe652be0c`) and
  `hotswap_state.rs` (wave 40, `5860760e2`) via `#[path]`.
- `scripts/sound_host_gate.sh` now runs each module's host tests with
  `rustc --test -D warnings` (87 tests in all).

Held (live path, `sound.rs`), each to come as its own small PR with an x17
audio check:
- Routing failover wired into the mixer (route changes set master volume and
  mute; Bluetooth gets the mix only when the router picks it).
- Master EQ in the mix, limiter instead of the plain clamp, underrun de-click.
- Per-stream Q15 gain ramp and meters (nothing reads the meters yet).
- Replacing the direct PCM FIFO with the SPSC ring (Bell is single-threaded,
  so this buys nothing today).
- Crediting taken frames to PLAYED when the card refuses a period: sent as a
  separate one-behaviour PR.

Reworded: "Glitchless", "Hardware Collar Mic Shutter" and "physical" lock
wording. The shutter is a software gate driven by Collar, so the comments now
say "Collar mic shutter". Type names are unchanged.

Review fixes (Codex, on the PR):
- `ZcAudioStream::write_zero_copy`/`push_frames` took `&self` on a `Sync`
  type, so two callers could build overlapping `&mut` slices of the ring.
  Both now take `&mut self`; the `Sync` safety note says why that is enough.
- `FirConvolver`: a settled bypass froze the overlap tail and replayed it on
  re-enable. The tail is now cleared on the settled-bypass path (both entry
  points). Test added.
- `compressor_bus` `LinkwitzRiley2`: backward-Euler 1-poles with a
  complementary highpass did not sum flat (about -7.6 dB at 12 kHz with a
  12 kHz crossover at 48 kHz). The LR2 path now uses bilinear (TPT) 1-poles,
  whose `LP^2 - HP^2` is an all-pass; tests check the band sum stays within
  0.1 dB from 50 Hz to 18 kHz and the TPT gain against `tan`.

Left out: fuzz target `fuzz_sexnet_display_bell_files_pipe` (also pulls in
sexnet, sexdisplay and sexfiles sources outside this slice).

Tests: `bash scripts/sound_host_gate.sh`; the Python tests that read sexbell.
Image target: `RUSTFLAGS="-C relocation-model=pic -C link-arg=-pie" cargo
build --release --target x86_64-sex.json ... --manifest-path
servers/sexbell/Cargo.toml` builds; no new warnings (the existing ones are
in `main.rs`/`hdmi.rs`).
