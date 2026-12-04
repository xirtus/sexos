# x17 GA104 LG R535 replay prerequisites

## Evidence boundary

The accepted LG Ventoy v4 run used Nouveau 6.13.8 with GSP R535.113.01 on
the x17. The user saw red/blue and then green/yellow checkerboards on the LG
HDMI sink. The preserved report is
`docs/handoff/data/x17_r535_ventoy_hdmi/HARDWARE_RUN_V4_2026_12_04.md` at
commit `6dde26482`; its boot ID is
`b3f0ca5c-ea1e-4cbf-9645-937a4f39c162`. The original top-level Ventoy
manifest SHA-256 is
`2ccae1bc4b8f3cfe4dcb93d41098f805c4d539ddcee1545f7f84964b8d9942e3`.
The reproducible, lossless method map is
`docs/handoff/data/x17_r535_ventoy_hdmi/analysis/v4_display_map.json` in
the same commit. These observations describe a working Linux sequence; they
do not expose proprietary GSP decisions or prove a SexOS output.

## Captured order and bytes

| Phase | Channel | PUT dwords | Payload SHA-256 | Relevant state |
| --- | --- | ---: | --- | --- |
| Startup initialization | C67D | 0→42 | `82a1a14e53f4ec5932c5aea0e1858af994a63826e27da9a6da2752b0f76e2075` | Core notifier and eight window bounds |
| Startup owner | C67D | 42→96 | `580d7e69220bc1ab99ea3a26f37954625663463d37a74e2362ab8e04f301e496` | 3840×2160 timing; `0x200c/0x2028=0x2367b880` = 594 MHz |
| Startup window | C67E | 0→37 | `41b409c770b3844f8827ec4839505aa23971c178736e5d8cae8763c9cc85027e` | 3840×2160, pitch `0xf0` × 64 = 15,360 bytes, image offset `0x22000` × 256 |
| Startup final | C67D | 96→110 | `cdcc743cef33b44255cca157f3b560ad4c41c839e61af82b6685a17f7aeba99b` | Interlocked window/core update |
| First 1080p modeset | C67E | 37→66 | `dd0def827ea3853a095f9cb6e62c287c48aa7ebc29b4fad149247e2985180961` | Alternate notifier `0x70`, pitch 7,680, image offset `0x42000` × 256 |
| First 1080p modeset | C67D | 110→153 | `76423445c73d56470cf7b6b76cdd2760e297c126b79832118357d56b269c0e19` | Full 1080p head reprogram; output-resource data `0xfc00004c` |

The first 4K image starts at VRAM `0x2200000` and has a visible footprint of
33,177,600 bytes. The later 1080p image starts at `0x4200000` and has a
visible footprint of 8,294,400 bytes. The addresses, pitches, mode change,
alternate notifier and paired C67E/C67D update are all part of the oracle.
The ONN capture is a different path: it starts at 1080p and its subsequent
same-mode publication is C67E only, PUT 37→62. The isolated opt-in ONN packet
in commit `ef2d0ada8` must not be described as this LG replay.

## Missing SexOS prerequisites

1. **4K60 HDMI link.** `crates/sex-gpu-nv/src/scanout.rs` defines only
   `P1080p60` and `P720p60` in `HdmiMode`, and `select_hdmi_mode` considers
   only those modes. `servers/sexgpu-nv/src/hdmi_prepare.rs` rejects pixel
   clocks above 340 MHz and supplies `SinkCaps { scdc: false, scrambling:
   false, scramble_low_rates: false }`. Although EDID parsing and the R535
   `SET_HDMI_SINK_CAPS` bits exist, no sink-side SCDC/DDC write path exists in
   the GPU driver. The safety contracts in
   `crates/sex-gpu-nv/src/hdmi_diagnostic.rs` and `display.rs` explicitly
   require the caller to finish required SCDC setup before configuring HDMI.
   A 594 MHz 4K startup cannot be called an exact or validated replay until
   this link prerequisite and a live EDID capability gate are implemented.
2. **Two concurrently owned scanout surfaces.** `DisplayVram` in
   `crates/sex-gpu-nv/src/display_vram.rs` has one `scanout` slot;
   `reserve_linear_scanout` rejects a second reservation. Its existing
   one-shot test-pattern stager writes only that one extent. The LG startup
   and modeset use different physical image offsets and sizes. Both surfaces
   must be staged, disjoint from firmware and each other, and retained through
   completion or confirmed reset. The image context may cover them only under
   an explicitly validated VRAM descriptor and exact method offsets.
3. **Second paired submission.** `DisplayChannels` in
   `crates/sex-gpu-nv/src/display_dma.rs` currently stages a fresh pair once
   and marks it `Completed`. The LG replay needs a bounded append to both
   coherent pages after the first GET and notifier completion, reset of the
   alternate window record at `0x70`, window PUT 37→66 and core PUT 110→153,
   plus GET/notifier/fault checks. The existing ONN-only diagnostic appends
   only C67E and cannot stand in for this paired transition.

## Implementation gate

Implement and host-test those three prerequisites in that order. Compare
the staged first and second command ranges against the exact preserved
payloads above, normalizing only the owned VRAM addresses. On hardware,
require the powered LG EDID, successful SCDC/link setup, two pinned image
readbacks, first 4K completion, then the paired 1080p completion. Read back
GET, notifier and FE state after each publication and retain all old VRAM/DMA
backing on any timeout. Visible checkerboards are a separate final gate.

No LG 4K replay feature or hardware deployment is included in this report.
