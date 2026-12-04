# Megawave port: sexusb standalone helper modules

2026-12-04. From Gemini's `backup/megawave/integrated` branch (fork point
`236e25a3`), servers phase. Needs an x17 proof before merge.

What came over (new files, unchanged):
- `eject_guard.rs` (`d90a395b3`): safe-eject guard for removable storage
  (dirty-write count, flush receipt before power-down, surprise-removal flag).
- `ctap2_hid.rs` (`5fd1f861a`): FIDO CTAPHID packet framing and reassembly and
  a small CTAP2 CBOR codec (getInfo, makeCredential, getAssertion,
  clientPIN requests). Framing only: no cryptography, no attestation checks.

Declared in `usb.rs` with `#[path]` and `#[allow(dead_code)]`, as on the
megawave branch; nothing calls them yet. The eject-guard wiring into the
storage paths is a separate live-path PR.
`scripts/tests/test_sexusb_helper_modules.py` runs each module's
`rustc --test` suite in CI's host regressions. All three are zero-heap.

Left out:
- `isoc_stream.rs` (`83490f24d`): isochronous microframe scheduler. Codex
  review on #1062 found three design faults: `on_sof_tick` refills the ring
  but throws the new descriptors away (no API hands them to the caller, and
  `schedule_next` then reports the ring full); bandwidth is admitted on the
  per-interval average while all streams start on the same microframe, so
  their peak can exceed the budget; and the queued horizon (interval x ring
  depth) can exceed half the 14-bit MFINDEX cycle, where `mfindex_diff` can no
  longer tell past from future. Fixing these is a redesign, nothing calls the
  module, and the live `isoch.rs` already covers the TRB side, so it is
  dropped.
- `hid_descriptor.rs` (`83490f24d`): a second HID report-descriptor parser.
  The live `hid.rs` already parses pointer, keyboard and media layouts, and
  nothing would call the new one. Dropped as a duplicate.
- Fuzz targets `fuzz_fde_uvc_ipp_ctap2` and `fuzz_store_delta_usb_hid`: they
  also pull in sexfiles modules (held) or the dropped `hid_descriptor.rs`.

Wording: nothing to change.

Tests: module suites (5 and 8 tests, no warnings);
`test_sexusb_helper_modules.py`, `usb_wheel_host_gate.sh`,
`usb_isoch_host_gate.sh`, `test_browser_wheel_gate`,
`test_input_payload_privacy`, `test_memory_authority_log`,
`test_runtime_proof`. Image build for `x86_64-sex.json` (no extra cfgs in the
build spec for sexusb): builds, same 6 warnings as master.
