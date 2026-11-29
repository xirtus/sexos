# 2026-11-29: Splicy opens its full editor window (Splicy Studio), shipped in every image

On the x17 (test 49) the launcher's Splicy opened a text window. Cause: the tile ran
`/bin/splicy`, the older clip-first program, which without a clip only prints
"Usage: run splicy @talk.webm @talk.words". The full editor, Splicy Studio
(`apps/splicy-studio`, the xirtus/Splicy submodule: timeline, Text panel with the
transcript, Export), was only built by CI's recording job for its gate and never staged
into `iso_root/programs`, so it was never in `/bin`.

- New build stage `splicy_studio` (`sexos_build_spec.toml`, before `boot_image`): copies
  `SEXOS_SPLICY_STUDIO` (a prebuilt binary) or, when the submodule is checked out, builds it
  with `scripts/build_splicy_studio.sh` into `target/splicy-studio` and stages it as
  `iso_root/programs/splicy-studio`. Without the submodule it logs
  `[splicy.studio] note: ... left out` and the image goes on without it. Programs are not
  in `boot.img`, so system slots don't grow.
- CI's image job checks out submodules, so the `sexos-image` artifact the OTA refreshes
  `/bin` from carries `/bin/splicy-studio`.
- Launcher: the Splicy tile and the `video-editor` alias start `splicy-studio` (no
  `splicy` alias: Spindle's `run` resolves aliases, and `run splicy @clip` stays the
  clip-first program). `sex_pdx::spotlight::program_fallback` names the smaller program to
  start when a studio edition is missing (`splicy-studio` -> `splicy`,
  `moan-studio` -> `moan`); Spotlight glue and Voyeur use it instead of a Moan-only check.
- Loom's "Open in Splicy" runs `/bin/splicy-studio @files`.
- `run splicy` without a clip starts `splicy-studio` and closes its own window
  (`[splicy.studio.handoff] started`); the usage text is shown only when Studio is absent.
  `run splicy @clip @words` is unchanged, so its gates keep passing.
- Branding (Splicy 9429eec, submodule bumped): the header starts with the SexOS lips
  (Studio draws them from `sex_pdx::brand`'s outline, crimson tone, via
  `brand::set_mark`) and Splicy's wordmark in one green (#22c55e, Andreas: the rainbow was too much). The default highlight is SexOS pink `#d6336c`
  (sex-theme `DEFAULT_ACCENT`), and the colours it drives (focus, playhead, timecodes,
  track targets, primary buttons) follow it; Premiere's blue is gone.
