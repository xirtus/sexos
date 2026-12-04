# x17 GA104: 4K60 desktop scaler gate

The x17 v299 boot established a visible 3840×2160 test image, a roughly
17 ms raster-wrap period, and sink SCDC `0x20/0x21/0x40 = 0x03/0x01/0x4f`
after one second. This establishes the output link and does **not** establish
a live 4K desktop. The current live desktop remains a 1920×1080 producer and
scanout pipeline.

## Exact blockers in current source

1. `sex-pdx::nvidia_desktop_strip` fixes the BOOT mailbox at 1920×1080.
   `sexdisplay::nvidia_snapshot::SnapshotPublisher::step` accepts only those
   dimensions. This is the compositor's current logical source resolution.
2. `sexgpu-nv::hdmi_prepare::stage_desktop_snapshot` rejects every mode except
   `P1080p60`. `DisplayVram::desktop_row_range` admits only 1920×1080,
   7680-byte pitch strips. CE2 upload and the PRAMIN fallback use the same
   source row count and the existing two 8 MiB image allocations.
3. `hdmi_prepare` rejects combining the 4K pattern profile with desktop
   snapshot, CRC, and second-image features. `HdmiDiagnostic::prepare_with_image`
   similarly requires a single, native-sized 4K image. The 4K60 profile
   therefore cannot reach the desktop loop by a feature-flag combination.
4. `scanout::plan_mode` assumes the source footprint equals output timing.
   It writes C67E `SET_SIZE`, `SET_SIZE_IN`, and `SET_SIZE_OUT` to the same
   dimensions. Its repeated-window encoder admits only `P1080p60`, head 0,
   window 0, with the ONN-captured 37/62-dword cursor positions.

## Source-backed route

Keep the independently verified 4K60 SCDC, HDMI timing, audio route, and
1080p producer. Scale the 1920×1080 C67E window to the 3840×2160 head:

| Register | Intended value | Source |
| --- | ---: | --- |
| C67D head viewport in/out `0x204c/0x2058` | 3840×2160 | Existing v299 4K60 head packet |
| C67E image `SET_SIZE` `0x224` | 1920×1080 | R535 `clc67e.h` image dimensions |
| C67E pitch `0x230` | 120 × 64 bytes | Existing qualified 1080p desktop backing |
| C67E `SET_SIZE_IN` `0x298` | 1920×1080 | R535 `clc67e.h` scaler input |
| C67E `SET_SIZE_OUT` `0x2a4` | 3840×2160 | R535 `clc67e.h` scaler output |
| C67E `SET_CONTROL_INPUT_SCALER` `0x2a8` | Capture required | R535 `clc67e.h` defines horizontal and vertical tap fields |

R535 headers define these fields, but they do not prove a particular tap
value, packet grouping, or whether the x17 accepts this scaled mode. The
existing R535 LG capture's first C67E packet is a **native 3840×2160**
37-dword packet, not the desired 1920→3840 scaled packet. Reusing its
37-dword second-window offset for an extra scaler method would be an
unverified command stream.

## Capture gate and implementation order

1. On Void with R535 and the same LG, request a 3840×2160/60 Hz output
   while rendering a 1920×1080 framebuffer at 2× output scale. Capture the
   first complete C67D/C67E owner and window packets and one A→B window
   flip, including exact PUT cursors, methods `0x224`, `0x230`, `0x298`,
   `0x2a4`, `0x2a8`, image offsets, notifier records, and output CRCs.
   Verify the visible image and EDID identity before treating it as an oracle.
2. Add an explicit scaled-window planner whose source and output sizes are
   separate. Keep native `plan_mode` and its packet bytes unchanged. Validate
   the 1080p footprint against the 8 MiB owned image and 4K timing against
   the LG EDID/SCDC gate. Encode the captured scaler method and cursor
   positions under an opt-in 4K60-desktop feature.
3. Admit that feature through `prepare_with_image` with two disjoint 1080p
   VRAM images and the existing producer/CE2 upload path. Keep the 4K60 link
   and 1080p fallback as separate signed builds. Require first-frame CRC,
   changed-frame CRC, notifier completion, HPD/EDID match, clean VT-d, and
   moving Stream Tube content before promoting it to the default desktop.
4. Native 3840×2160 desktop rendering is a later, distinct project: enlarge
   the compositor and BOOT mailbox and qualify its memory/bandwidth budget.
   The scaled route should not be reported as native 4K UI resolution.

At 60 frames/s, a full XRGB8888 1080p frame is about 0.50 GB/s of image
payload, versus about 1.99 GB/s for 4K. The current CE2 image upload can
remain 1080p while the display engine performs the 2× presentation scale.

## References

- [NVIDIA R535 C67E class definition](https://github.com/NVIDIA/open-gpu-kernel-modules/blob/535.113.01/src/common/sdk/nvidia/inc/class/clc67e.h), `SET_SIZE` and scaler methods.
- [NVIDIA R535 C67D class definition](https://github.com/NVIDIA/open-gpu-kernel-modules/blob/535.113.01/src/common/sdk/nvidia/inc/class/clc67d.h), head viewport methods.
- [x17 captured native 4K first window](X17_GA104_LG_R535_REPLAY_PREREQUISITES_2026_12_03.md).
- [x17 v297–v299 physical link evidence](X17_GA104_MEDIA_AND_HDMI_AUDIO_2026_12_04.md).
