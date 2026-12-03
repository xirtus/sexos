# W29-L8 Handoff Ledger — SexOS 1.0 End-to-End Cross-App Workflows

- **Date:** 2026-12-02
- **Wave / Lane:** Wave 29 — Lane 8 (`W29-L8`)
- **Branch:** `next-wave/w29-l8-e2e-workflows`
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l8-office-ai-suite`

## Deliverables

1. `tests/e2e_sexos_workflows.rs` — Standalone host-runnable end-to-end integration suite importing the real production modules directly via `#[path = "../..."]` and proving all 3 flagship SexOS 1.0 cross-app user journeys plus negative-path security invariants across 8 E2E `#[test]` functions (185 total tests including imported production module unit tests).
2. `docs/handoff/ledger/2026-12-02-w29-l8-e2e-workflows.md` — This handoff ledger.

## Production Modules Verified End-to-End

- **Journey 1 — Kaleidoscope -> Qupid (`SXCH` v1 Cinema Mode Handoff):**
  - `crates/sex-web/src/cinema_handoff.rs` (plus `media_session.rs`, `yt_compat.rs`)
  - `apps/play/src/cinema_receiver.rs` (plus `hls_dash.rs`, `spatial_audio.rs`)
- **Journey 2 — Polyamour -> Splicy -> Moan -> Splicy (`SXMG` + `SXST` Creative Studio Round-Trip):**
  - `apps/polyamour/src/motion_export.rs`
  - `apps/splicy/src/motion_import.rs`, `apps/splicy/src/stem_roundtrip.rs`, `apps/splicy/src/timeline_edit.rs`, `apps/splicy/src/smart_ingest.rs`, `apps/splicy/src/brand_style.rs`, `apps/splicy/src/audio_duck.rs`, `apps/splicy/src/color_grade.rs`, `apps/splicy/src/hdr_log.rs`
  - `apps/moan/src/stem_exchange.rs`, `apps/moan/src/smpte_sync.rs`, `apps/moan/src/spectral_fft.rs`
- **Journey 3 — Tatami Omarchy/Hyprland 1-Click Migration -> Silk-Shell Window Rules & Semantic Spotlight:**
  - `apps/settings/src/os_migrator.rs`
  - `servers/silk-shell/src/desktop_hub.rs` (`window_rules.rs`, `semantic_spotlight.rs`, `universal_palette.rs`, `quick_settings.rs`, etc.)

## E2E Integration Test Coverage (8 Tests)

1. `e2e_journey1_kaleidoscope_to_qupid_youtube_cinema_handoff` — Extrapolates live `MediaPositionState`, encodes a YouTube 4K60 AV1 `SXCH` v1 packet with chapters, subtitles, 5.1 audio, and same-origin `Referer`/`Cookie` scope; decodes and hydrates in Qupid `QupidCinemaSession`, verifying zero-rebuffer ABR priming, 5.1 spatial downmix, same-origin vs cross-origin header isolation, chapter navigation, playback advance, and subtitle track sync.
2. `e2e_journey1_kaleidoscope_live_dash_and_rate_sync` — Verifies live DASH `SXCH` handoff (`LIVE_DURATION_MS`, `1.25x` rate, Atmos 7.1), rate-scaled `advance_playback_ms`, and Picture-in-Picture display mode switching.
3. `e2e_journey2_polyamour_sxmg_to_splicy_timeline_overlay` — Polyamour exports `SXMG` v1 `MotionGraphicsBundle` (3D Smoothstep SLERP camera track + `LowerThirdTemplate`), bridges into Splicy `MotionOverlayClip`, applies live text/color overrides, and executes Z-depth-aware premultiplied-alpha compositing.
4. `e2e_journey2_splicy_to_moan_sxst_mastering_and_relink_roundtrip` — Splicy exports a 2-track 48 kHz/24 fps `MagneticTimeline` via `export_timeline_stems` into `SXST` v1 `StemPack`, Moan ingests stems + SMPTE markers and runs ITU-R BS.1770-4 YouTube `-14.0 LUFS` / `-1.0 dBTP` mastering via `export_mastered_sxst`, and Splicy non-destructively relinks mastered stems under strict 0-sample drift `RelinkPolicy::default()`.
5. `e2e_journey3_tatami_omarchy_migration_to_silk_window_rules` — Tatami `OsMigrator` parses a realistic Omarchy/Hyprland `hyprland.conf`, `.gitconfig`, and `~/.ssh/config`, verifies automatic SexOS app remapping (`firefox` -> `kaleidoscope`, `ghostty` -> `spindle`), translates `windowrulev2` entries into Silk-Shell `RuleEngine`, and verifies workspace pinning, opacity, and floating/centering on real `DesktopWindow` instances.
6. `e2e_journey3_migrated_workspace_semantic_spotlight_dispatch` — Registers migrated windows in Silk-Shell `DesktopHub`, dispatches Semantic Spotlight search to focus the migrated Kaleidoscope window, executes natural-language power-profile switching (`"switch to performance mode"`), and verifies Collar confirmation gating on `"graft polyamour"`.
7. `e2e_security_negative_malformed_sxch_and_sxst_rejected` — Verifies rejection of `javascript:` schemes, cross-origin cookie token leakage, tampered `SXCH` checksum & forged bad magic, tampered `SXMG` SHA-256 & bad magic, tampered `SXST` SHA-256 & bad magic, and strict relink rejection of drifted stem duration without mutating original tracks.
8. `e2e_security_negative_ssh_private_key_import_rejected` — Verifies Tatami `OsMigrator` always strips inline `BEGIN OPENSSH PRIVATE KEY` PEM blocks (even when `include_identity_files: true`) and skips `IdentityFile` by default while still importing safe SSH host metadata.

## Verification

```sh
rustc --edition=2021 --test -D warnings tests/e2e_sexos_workflows.rs -o /tmp/e2e_sexos_workflows && /tmp/e2e_sexos_workflows
```

- Compiler warnings: **0** (`-D warnings` clean)
- Full binary run: **185 passed; 0 failed; 0 ignored** (0.21s)
- E2E workflow tests (`e2e_`): **8 passed; 0 failed; 0 ignored** (0.18s)
