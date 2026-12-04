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

## SCDC/DDC source map and implementable boundary

Nouveau 6.13's [`nv50_hdmi_enable`](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/dispnv50/disp.c#L715-L760)
reads the sink's SCDC `TMDS_CONFIG` over the encoder's DDC I2C adapter,
preserves unrelated bits, sets `SCRAMBLING_ENABLE` and the 1/40 clock-ratio
bit when the TMDS clock exceeds 340 MHz, then writes that register **before**
`nvif_outp_hdmi`. The latter leads to R535's
[`SET_HDMI_SINK_CAPS` and `SET_HDMI_ENABLE`](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/nvkm/engine/disp/r535.c#L440-L545)
controls. Linux's [SCDC helper](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/display/drm_scdc_helper.c#L50-L131)
uses I2C slave `0x54`, register `0x20`; the two relevant bits are in the
[SCDC definitions](https://github.com/torvalds/linux/blob/v6.13/include/drm/display/drm_scdc.h#L36-L41).
The accepted LG v4 display recorder captures RM controls and C67D/C67E
pushes, **not** the sink-side I2C messages, so its successful screen does not
give us a byte-level x17 DDC receipt.

The pinned NVIDIA R535 headers offer potential GSP-RM transports:
[`NV2080_CTRL_CMD_I2C_READ_REG` (`0x20800603`) and `WRITE_REG`
(`0x20800604`)](https://github.com/NVIDIA/open-gpu-kernel-modules/blob/535.113.01/src/common/sdk/nvidia/inc/ctrl/ctrl2080/ctrl2080i2c.h#L172-L227),
as well as bounded buffer forms. That is an ABI definition, not proof these
controls work for the x17 display DDC port through this GSP session. SexOS
currently parses a DCB `DigitalPath.edid_port`, but has no live GPU DDC
transfer method; RM's `StaticInfo.i2c_port=16` is not an identified port for
this connector. Port numbering differs between some R535 I2C APIs, so a
hard-coded port would be unjustified.

The minimal hardware API needs to resolve this connected display ID and DCB
path to one verified DDC port, perform a bounded single-register read/write
through GSP-RM with its status checked, serialize that transfer with any RM
EDID read/modeset on the same port, and verify `TMDS_CONFIG` readback. A
separate read of `SCRAMBLER_STATUS` after source enable can then observe link
state; it cannot replace the config readback. The pure host module
`crates/sex-gpu-nv/src/scdc.rs` now plans the LG 4K60 register value and
checks the readback without touching hardware. A focused Void capture of
`drm_scdc_readb`, `drm_scdc_writeb`, and the encoder's DDC adapter/port on
the same powered LG sink would supply the missing bus map and actual bytes.

### x17 bus evidence without another Void boot

The preserved x17 Tether log at `sexwork/tether/logs/serve-2101.out`, lines
723403–723409, reports DCB version `0x41` and output path `index=3 output=0x2
connector=2 type=0x61 edid=5 heads=0xf assignment=0x2 links=0x1 hdmi=1`.
SexOS parses `edid=5` from DCB output word bits 7:4 in
`crates/sex-gpu-nv/src/dcb.rs`. This is a concrete board-described DDC index
for the physical HDMI route; it is **not** a demonstrated
`NV2080_CTRL_I2C_*` port argument. `GET_EDID_V2` works by display ID
`0x1000` and does not expose the bus transaction or RM port chosen inside
GSP-RM.

The [working LG v4 display map](data/x17_r535_ventoy_hdmi/HDMI_DISPLAY_MAP_V4_2026_12_04.md)
identifies its eight first-modeset R535 control IDs as `0x731144`,
`0x730288`, `0x730275`, `0x730273`, `0x730293`, `0x730288`, `0x730275`,
and `0x731144`; none is an I2C control. The recorder observes the display
RPCs and C67D/C67E pushes, not Linux's separate DDC adapter traffic. Thus
the LG's successful output proves a working sink configuration existed but
cannot identify its SCDC `0x20` bytes or timing from this trace.

SexOS's generic `RmSession::control` accepts up to 512 parameter bytes and
can frame a public R535 subdevice command; that only establishes transport
capacity. The official R535
[`NV2080_CTRL_I2C_RW_REG_PARAMS`](https://github.com/NVIDIA/open-gpu-kernel-modules/blob/535.113.01/src/common/sdk/nvidia/inc/ctrl/ctrl2080/ctrl2080i2c.h#L1232-L1330)
has `port`, `addr`, `reg`, `bufsize`, and a fixed 255-byte buffer, which fits.
No preserved x17 receipt shows `0x20800603` or `0x20800604` accepted by GSP,
which port value maps to DCB EDID index 5, or whether `addr` expects 7-bit
`0x54` versus wire-format `0xa8`. Those are the exact remaining proofs before
a sink-side write can be considered source-backed. A later read-only x17
candidate must correlate an SCDC read with the same sink's EDID and reject a
nonmatching or ambiguous bus; only then can a bounded write/readback path be
enabled.

## Bounded 4K30 pattern profile

Build PD53 as a separate x17 overlay on the working kernel and PD1.

```sh
RUSTFLAGS='-C relocation-model=pic -C link-arg=-pie' \
  cargo build --locked --release --target x86_64-unknown-none \
    -p sexgpu-nv --features diagnostic-hdmi-4k30-pattern
```

This profile selects only CTA VIC 95, 3840×2160 at 30 Hz with RGB888
and a 297 MHz TMDS character clock. Its gate requires a digital HDMI
sink with an HDMI Forum block, the exact VIC 95 timing and an advertised
maximum TMDS clock of at least 297 MHz. A VIC 97-only sink yields
`sink does not qualify for 297 MHz RGB 4K30` before any owned display
allocation or link changes. The normal mode selector still prefers
1080p60. Use the 4K30 feature by itself. The single-image feature
rejects the 1080p desktop mirror profiles when combined.

The profile stages one dynamically allocated 64 KiB-aligned VRAM image
and verifies the PRAMIN writes before binding. It revalidates HPD, EDID
and VT-d after staging, checks the sink again before publishing,
then requires the usual ownership and notifier receipts. It sends AVI
VIC 95 and GCP unmute. The host packet tests join the raster, viewport,
pitch, format, blend and interlock fields to the LG v4 startup
capture, with a 297 MHz rather than 594 MHz pixel clock and local NOP
alignment. The trial uses plain TMDS with source scrambling disabled.
It issues no sink-side SCDC writes. Start from the known 1080p TMDS
session or a fresh sink power cycle, since a preceding 4K60 source may
have left SCDC enabled on the sink.

Acceptance requires the same powered LG sink, the route log
`mode=P2160p30`, and `phase=4k30_pattern width=3840 height=2160
pitch=15360 clock_khz=297000` with `bytes=33226752 readback=verified`.
Require the publish and GCP receipts, a matching active RM route and
advancing scanlines in `phase=source complete`, an LG input status of
3840×2160 at 30 Hz, and all eight visible color bars. The current
stable 1080p build is the rollback.

Signed v271 (`sha256:9c7ee4044c9e7e11fb4a1341b5021eaba956008a9404dc1ed1a94d9ca684c7d9`)
was accepted in slot A and booted the one-time NVIDIA profile. PD53 verified
all 33,226,752 bytes of its 3840×2160 pattern readback, completed the
`P2160p30` display publication, sent GCP unmute, and read advancing scanlines.
The user independently saw rainbow stripes on the LG. The monitor's own mode
readout was not captured, so exact sink-side 4K30 timing remains unconfirmed.
The publish log included FE exception `0x83` with event error zero despite
completing; investigate that before treating this as a fully clean modeset.
Raw serial logs and SHA-256 manifest are in private `sexosdotfiles` commit
`3ba78b5`. This test does not establish 4K60, a 4K desktop, or video playback.

### Native 4K playback budget

| Backing or rate | Native 3840×2160 XRGB8888 |
| --- | ---: |
| Pitch | 15,360 B |
| Visible frame | 33,177,600 B |
| CPU mailbox with 4 KiB header | 33,181,696 B, one 32 MiB buddy allocation |
| Two compositor frames | 66,355,200 B, one 64 MiB buddy allocation |
| Two 64 KiB-aligned GPU front/back images | 66,453,504 B |
| CE2 visible payload at 30 Hz | 995.3 MB/s |
| CE2 visible payload at 60 Hz | 1,990.7 MB/s |

The single pattern uses just one of the listed VRAM images and the
existing display DMA pages. Native desktop/video output needs a separate
4K producer target because the x17 internal front is 1920×1080. It also
needs the larger BOOT mailbox and coherent uploader changes. Keeping the
245,760-byte staging buffer gives 135 full 16-row copies plus their
fences per frame. A 32-row staging buffer uses 491,520 bytes and 68
copies, including a final 16-row copy. The two existing CE destination
starts are only 16 MiB apart, so they need new nonoverlapping GPU virtual
windows and page-table capacity. Budget the scanout read and CPU
capture traffic as well as the CE payload. Stream Tube's bridge quality
list and rendered picture size currently top out at 1080p.

4K60 RGB uses VIC 97 at 594 MHz and still requires the SCDC path above.
Qualify the bus against the connected sink's EDID first, preserve and
verify the sink TMDS configuration register, then validate scrambled
source and sink state before permitting a 594 MHz publication.
