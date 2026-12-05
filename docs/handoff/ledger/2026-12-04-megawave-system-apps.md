# Megawave port: Loom, Tatami, Patchwork, Monitor, Abacus, Dreamroot, Vegavis, sexdrive queue

Ported from Gemini's `backup/megawave/integrated` (fork point `236e25a3`) as a diff, waves 1-38.
Commits: d7d629fb (wave 1), 02143dee, 9ad68354, 600862e6, 87225933, 77abb0c0, 12355df5,
3d7746f4, 19746c42 (wave 12), 39598f70, e4a2aebb, e102d50e, 687bc406 (wave 17), bf432bfe,
a5e44606 (wave 26), 86307e62 (wave 27), e59abbfb (wave 38), 4245449b (sexdrive `ioq`).

## What came over
- Loom (`apps/files`): `/` live filter, a preview side pane (Space), j/k navigation, batch
  rename engine, tag index, an Int8 HNSW vector index and a hybrid recall ranker.
- Tatami (`apps/settings`): theme specs, accessibility settings, grants model additions,
  profile sync with presets and rollback, and an importer for Linux/Omarchy/macOS dotfiles.
- Patchwork (`apps/store`): graft/prune dependency resolver with SemVer, binary delta patcher,
  SBOM / permission preview UI state.
- Monitor: sparkline telemetry deck (wired), live telemetry hub, flame sampler.
- Abacus: linear algebra and statistics, more units.
- Dreamroot (`apps/calendar`): RRULE engine, iCalendar parse/serialize with 3-way sync model,
  free/busy slot finder, Ctrl+S / Ctrl+E / Ctrl+N shortcuts. Only sexos changes; the shared
  `dreamroot-core` is untouched.
- Vegavis: GGUF v3 loader, Q4_0/Q8_0 matvec, tool DAG planner, context budget, skills.
- sexdrive: `ioq::InFlight` finds free and in-flight slots by bit scan (same results).

## Left out
- Pool-only font switch in Dreamroot, Loom, Tatami, Patchwork, Tether and the
  `default-features = false` lines: nothing maps an `SXFP` font pool yet (no text would draw).
  Vegavis dropping egui `default_fonts` is left out for the same reason.
- `apps/store/src/sig_verify.rs`: its "signature" is a SHA-256 tag computed from the public key
  and digest, so anyone can make one. Not a signature check.
- All of Tether's new modules (x9 protocol, remote display/audio, render offload, fabric
  session, continuity DnD/UI, "WireGuard" tunnel): unwired (`dead_code`), and the tunnel is a
  home-made ChaCha20 + HMAC scheme, not WireGuard.
- sexdrive `health`, `io_uring_sched`, `nvme_pipeline`, `wear_level_trim`: only reachable
  through `apps/sexdrive/src/main.rs`, held for #968.

## Reworded
- Loom: "Quick Look" -> "Preview"; "Spotlight Recall" -> "Recall" in text (type names kept).
- Patchwork: "SexOS App Store" -> "Patchwork"; "graft (install), prune (uninstall)" ->
  "graft, prune".

## Tests
`cargo test -p vegavis`, `-p abacus --no-default-features`, `-p settings`; release builds for
x86_64-sex-app (build-std) of files, store, monitor, calendar, settings, abacus, and sexdrive for
x86_64-sex. The sexdrive queue change touches the NVMe path: check on the x17.
