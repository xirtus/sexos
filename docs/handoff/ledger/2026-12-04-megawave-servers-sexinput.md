# Megawave port: servers/sexinput input modules (standalone)

2026-12-04. From Gemini's `backup/megawave/integrated` branch (fork point
`236e25a3`). Servers phase, part (a): new modules only; the live input path
(`main.rs` event loop, `touchpad.rs`) is unchanged apart from two `mod` lines.

What came over:
- `gestures.rs`: palm filter, inertial scroll, 3-finger swipe and pointer
  curve engine (wave 2, `3606be799`).
- `keymap_layers.rs`: keymap layers and tap-hold keys (`2bf2b4626`); it
  includes `chord_engine.rs` and `pointer_accel.rs` via `#[path]`
  (`cff0007a5`).
- `scripts/input_modules_host_gate.sh` runs their host tests
  (`rustc --test -D warnings`, 32 tests) and a CI step calls it.

Held: Gemini's `touchpad.rs` change, which routes every touchpad frame
through the new palm filter, its own acceleration (on top of the
recognizer's), inertia and a replacement 3-finger swipe path. That is a
rewrite of the x17 trackpad path; it needs splitting into one-behaviour PRs,
each with an x17 trackpad check.

Reworded: "macOS-caliber", "macOS-feel" and "Libinput/macOS-grade" in module
headers.

Tests: the host gate above; sexinput builds for `x86_64-sex.json` with the
image flags, normally and with `--cfg sexos_input_payload_proof`, with the
same 16 warnings as master; Python tests that read sexinput pass.
