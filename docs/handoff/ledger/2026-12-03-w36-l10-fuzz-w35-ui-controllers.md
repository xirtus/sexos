# Wave 36 Lane 10 Handoff Ledger — Wave 35 Live UI Controller Fuzz Targets

- **Date:** 2026-12-03
- **Lane:** Wave 36 Lane 10 (`W36-L10`)
- **Branch:** `next-wave/w36-l10-fuzz-w35-ui-controllers`
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l10-fuzz-ota-hygiene`

## Summary of Changes

Added 2 new Wave 35 Live UI Controller fuzz targets, realistic seed corpora, and CI workflow registration without modifying `fuzz/Cargo.lock`:

1. **`fuzz/fuzz_targets/fuzz_kaleidoscope_silk_glass_ui.rs`** (4 seeds in `fuzz/seeds/fuzz_kaleidoscope_silk_glass_ui/`):
   - `apps/kaleidoscope/src/conquest_ui_controller.rs` (`ConquestUiController`): exercises multi-tab navigation, BFCache back/forward, Copilot summarize/Q&A/CSV export, Collar taint firewall side-effect refusal (`GuardVerdict::Allow` never granted for unconfirmed web-tainted side effects), PKU key bounds (`1..=15`), X9 tab teleportation, Cinema handoff, and DevTools drawer snapshots.
   - `servers/silk-shell/src/shell_ui_actions.rs` (`ShellUiDispatcher` + `DesktopHub`): exercises OOBE, A/B `hotswap` boot menu, X9 Continuity HUD, Semantic Spotlight, and wallpaper accent sync. Enforces WCAG-AA `contrast_x100 >= 450` rejection (`ShellUiError::InsufficientContrast`) and lock-screen fencing (`ShellUiError::SessionLocked` on all commands while locked).
   - `servers/sexdisplay/src/glass_compositor_pass.rs` (`GlassCompositorPass`): exercises wallpaper hash theme cache hits/misses, WCAG-AA compliance, `Full`/`ReducedMotion`/`LowPower` quality modes, z-ordered frosted panels & SDF drop shadows, and strict damage-rect clipping (verifying zero pixels outside `damage_rects` are modified).

2. **`fuzz/fuzz_targets/fuzz_studio_office_tether_ui.rs`** (6 seeds in `fuzz/seeds/fuzz_studio_office_tether_ui/`):
   - `apps/splicy/src/studio_color_ui.rs` (`StudioColorUi`): exercises node graph edits, Lift/Gamma/Gain, HSL qualifier, PowerWindow, `.cube` LUT parsing, A/B wipe, undo/redo, and `render_and_analyze_rgba8` scope metrics.
   - `apps/polyamour/src/sculpt_csg_ui.rs` (`ModifierStackUi`): exercises Catmull-Clark subdivision, crease weights, Boolean CSG (`Union`/`Subtract`/`Intersect`) with `Box`/`Sphere`/`Cylinder` operands and TRS transforms, stack reordering, mute, apply, and undo/redo.
   - `apps/moan/src/synth_session_ui.rs` (`SynthSessionUi`): exercises Wavetable/FM4Op/Dual modes, operator/unison/ADSR/MIDI actions, clip launcher, and stereo rendering with strict NaN/Inf-free audio & peak-meter assertions.
   - `apps/spreadeagle/src/charts_audit_ui.rs` (`SpreadsheetUiController`): exercises chart wizard SVG export, formula audit graph, and RFC 4180 CSV import with strict formula-injection neutralization assertions (`=`, `+`, `-`, `@` prefixed with `'` and zero active formulas when `allow_untrusted_formulas = false`).
   - `apps/pdf/src/vellum_forms_ui.rs` (`VellumUiController`): exercises AcroForm focus/editing/XFDF/JSON export and enforces two-step irreversible cryptographic redaction (`ConfirmationRequired`, `ConfirmationTokenMismatch`, `RequestApplyRedactions` -> `ConfirmApplyRedactions`, `verify_zero_residue`, and `RedactionCertificate` validity).
   - `apps/tether/src/continuity_ui.rs` (`TetherContinuityUi`): exercises raw `SXCN`/`SXP9` wire frame ingestion, Collar peer pairing/consent/pruning, clipboard/drag/teleport actions, and enforces untrusted peer SXTP rejection with HUD security banner assertion.

3. **Build & CI Wiring:**
   - Registered both `[[bin]]` targets in `fuzz/Cargo.toml` (`103` -> **`105`** total fuzz bins; `fuzz/Cargo.lock` untouched).
   - Added 4 + 6 realistic seed files under `fuzz/seeds/` (`103` -> **`105`** seeded targets).
   - Registered both targets in `.github/workflows/assurance.yml` (`77` -> **`79`** CI fuzz bins in both `cargo check --locked` and the `cargo fuzz run` smoke loop, plus `servers/silk-shell/src/shell_ui_actions.rs` in workflow `paths` triggers).

## Verification Results

- `cd fuzz && cargo check --locked`: **PASS** (0 warnings on both new targets; `fuzz/Cargo.lock` unchanged).
- `ruby -ryaml -e "YAML.load_file('.github/workflows/assurance.yml'); puts 'YAML OK'"`: **PASS (`YAML OK`)**.
- `python3 -m unittest scripts/tests/test_competitive_matrix.py scripts/tests/test_wave22_architecture_invariants.py scripts/tests/test_wave29_rc_gate.py scripts/tests/test_kaleidoscope_conquest_gate.py`: **PASS (24/24 tests OK)**.
- Fuzz inventory check:
  - `fuzz/Cargo.toml` `[[bin]]`: `103` -> **`105`**
  - `.github/workflows/assurance.yml` CI `--bin` targets: `77` -> **`79`**
  - `fuzz/seeds/*` seeded target directories: `103` -> **`105`**
