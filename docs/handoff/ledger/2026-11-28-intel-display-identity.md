# 2026-11-28 Intel display lease: identity fixed, receipt on, takeover held

- x17 tether logs (Nov 26-28) never showed a `[display.intel*]` line. The kernel granted
  Display the Intel register lease (slot 27, 0xd0000 bytes, no command grant), but
  `pci_command::identity` went through `held_device`, which requires a command grant and
  an NVIDIA-sized view, so `device_identity(27)` always failed and `intel::report()`
  returned false silently. AMD's slot 29 had the same refusal.
- Kernel: `identity` falls back to `display_registers`, which accepts only the exact
  display register lease at slot 27/29 (no command, no virtio, class 0x03, Display's own
  region id, QUERY_VIEW|READ|WRITE, no DMA, length within the display block).
- Display: `report()` now logs why it stops (`identity=0`, `supported=0`). The receipt
  (pipes, link M/N, watermarks, ports, backlight, DPCD, EDID timings) runs on every boot.
- `intel::TAKEOVER = false`: the native takeover and boot-time refresh change wait for an
  x17 test image (15-19) receipt, since neither has ever run on hardware.

## Shell: Control Hub hide could be lost (found by this PR's payload proof)
- CI capture: `[display.meta_hub] visible=1` arrived after the Shell had already hidden the
  hub and no `visible=0` ever followed, so the hub stayed over Kaleidoscope's TLS tile
  (64,016 mismatched pixels). `sync_display` only records `last_sent` when the show's final
  call returns 0, so a show Display applied but replied to with an error left the Shell
  believing the hub was hidden, and the hide was skipped; `poll` then stopped while hidden.
- Fix (`servers/silk-shell/src/meta_hub_glue.rs`): `shown` is set as soon as a show goes out
  and cleared only when Display accepts a hide; while it is set the hide is owed and `poll`
  keeps retrying it, at most every 50 ticks so a busy Display is not flooded.
