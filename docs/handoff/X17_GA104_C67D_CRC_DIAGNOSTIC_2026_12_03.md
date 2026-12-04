# GA104 C67D CRC diagnostic draft

The current v247 LG HDMI output is solid white although C67D/C67E updates
complete, head scanlines advance, and eight opaque color bars remain in owned
VRAM. A CRC notifier can separate a static compositor frame from a pixel path
that changes after the output resource.

## Source map

- NVIDIA R535 `clc67d.h`: `HEAD_SET_CONTEXT_DMA_CRC(head)` is method `0x2180`
  for head 0; `HEAD_SET_CRC_CONTROL(head)` is `0x2184`; controlling channel
  `CORE` is `0x20`, and primary `SOR0` is `0x50 << 12`.
- Nouveau v6.13 `dispnv50/corec57d.c` enables `crcc57d` for the R535 C67D
  path when `CONFIG_DEBUG_FS` is set. `crcc57d.c` binds a writable VRAM
  notifier and sets the source with those two methods. `crcc37d.h` defines
  the full 65,536-byte notifier: 32-byte header and 2,047 32-byte entries
  with compositor, raster-generator and output CRC words.
- `crcc37d.c` treats bit 0 of the context header as finished and bits 1..6
  as overflow. It reads `rg_crc` for raster source and `output_crc[0]` for
  output source. Its comment says the first CRC is not guaranteed to appear
  on the next vblank.

The host-tested `display_crc` module encodes the two methods and decodes the
notifier layout. It does not touch hardware.

## Required live integration

1. Before opening the display channels, reserve a separate 64 KiB aligned
   extent inside the verified host VRAM partition. Add it to `DisplayVram`'s
   retained reservation table; it must not overlap scanout, sync, instance,
   BAR roots, firmware, or any inherited framebuffer.
2. Zero and read back the entire notifier through the owned PRAMIN aperture.
   Add one *core-user* RAMHT entry and a 24-byte descriptor at unused instance
   offset `0x2260`, using a fresh handle distinct from sync/global/image.
   Descriptor flags must be `0x45` (writable local VRAM) and START/LIMIT must
   bound only the 64 KiB notifier. Include this entry in the initial RAMHT
   stage, before core channel publication. Verify all five descriptor words
   and the GPU-visible hash entry before the first PUT.
3. After the existing paired commit and any opt-in second window pass, require
   C67D/C67E `GET == PUT`, clean FE exception, and an active, unchanged
   HDMI route. Append to the retained C67D push page at its current PUT:
   `0x2180=crc_handle`, `0x2184=0x00050020` for SOR0, then the ordinary
   un-interlocked C67D UPDATE. Use explicit ordering and a bounded GET wait.
   Mark the display channel state `CommitUnconfirmed` before advancing PUT;
   on any timeout retain the context, notifier, scanout and both push pages.
4. Wait for at least two advancing vblanks, then poll the notifier through
   PRAMIN for a bounded interval. Capture header status/overflow and several
   entry indices, including compositor, RG and output words. A single
   nonzero CRC does not identify the image. Compare two deliberately different
   complete owned-surface frames, each with a verified display commit, or
   compare a measured Linux oracle CRC for the same pattern and mode.
5. Record raw C67D appended packet bytes, source/EDID/route, C67D GET/PUT,
   notifier words, FE exception, RTX VT-d counters, and the TV's observed
   image. Never free the notifier until the channel has been confirmed idle
   or the GPU generation has been reset and retired.

## Why this remains a draft

`DisplayChannels::stage_plan` currently requires a fresh channel, and its
one-shot commit ends in `Completed`. The new same-mode helper appends only to
the **window** channel. A CRC capture needs an independently validated core
append API plus a new pinned 64 KiB VRAM allocation and RAMHT binding.
Writing the CRC methods without those two ownership pieces could let the GPU
DMA outside an owned range. The pure codec is ready for integration; no live
CRC command has been sent to the x17.

## References

- NVIDIA R535: <https://raw.githubusercontent.com/NVIDIA/open-gpu-kernel-modules/535.113.01/src/common/sdk/nvidia/inc/class/clc67d.h>
- Nouveau v6.13: <https://raw.githubusercontent.com/torvalds/linux/v6.13/drivers/gpu/drm/nouveau/dispnv50/corec57d.c>
- Nouveau v6.13: <https://raw.githubusercontent.com/torvalds/linux/v6.13/drivers/gpu/drm/nouveau/dispnv50/crcc57d.c>
- Nouveau v6.13: <https://raw.githubusercontent.com/torvalds/linux/v6.13/drivers/gpu/drm/nouveau/dispnv50/crcc37d.h>
- Nouveau v6.13: <https://raw.githubusercontent.com/torvalds/linux/v6.13/drivers/gpu/drm/nouveau/dispnv50/crcc37d.c>
