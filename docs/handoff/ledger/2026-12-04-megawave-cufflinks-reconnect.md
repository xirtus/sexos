# Megawave port: cufflinks auto-reconnect scheduler (module only)

2026-12-04. From Gemini's `backup/megawave/integrated` branch (fork point
`236e25a3`), servers phase. Needs an x17 proof before merge.

What came over:
- `servers/cufflinks/src/reconnect.rs` (wave 4, `d90a395b3`): per-bond
  reconnect scheduler (audio and HID first, 1 s to 30 s backoff, quiet after
  six retries, reset on wake) and battery telemetry with low-battery flags.
  Declared as `mod reconnect;` with `#[allow(dead_code)]`; nothing calls it
  yet. The wiring into `run_host` is a separate, live-path PR.
- `scripts/tests/test_cufflinks_helper_modules.py` runs its `rustc --test`
  suite in CI's host regressions.

Reworded: "AirPods-style Bluetooth auto-reconnect" -> "Bluetooth auto-reconnect
scheduling ... for bonded devices".

Left out:
- `hid_multipoint.rs` (wave 15, `dc4e87521`): a two-host multipoint arbiter.
  Multipoint is peripheral-side logic (a headset choosing between two hosts);
  cufflinks is the host. Gemini's wiring fed it our peripherals as if they
  were hosts and threw every result away (`let _ = ...`). Dropped.
- `le_audio_lc3.rs` (wave 15): LE Audio CIS/BIS state machines and BAP preset
  tables. It has no LC3 codec despite the name, and cufflinks has no HCI ISO
  channel path to drive it; its only wiring was one bookkeeping call. Held as
  speculative.

Tests: `rustc --edition=2021 --test servers/cufflinks/src/reconnect.rs` (6
pass, no warnings); `test_cufflinks_helper_modules.py`;
`test_cufflinks_idle_gate.py`. Image build for `x86_64-sex.json` with the
image builder's `--cfg aes_force_soft`: builds with no new warnings.
