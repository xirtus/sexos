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

The host-tested `display_crc` module encodes the methods and decodes the
notifier layout. The optional live integration is now on
`codex/ga104-crc-live`; it has not run on hardware.

## Opt-in live integration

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
3. After the existing paired commit and before the distinct second-image pass, require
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

The server feature `diagnostic-hdmi-live-crc` is disabled by default and
requires the separately owned two-image path. It adds
a 64 KiB `DisplayVram` reservation, zeroes and verifies its sixteen pages,
binds a distinct core-user RAMHT context at instance offset `0x2260`, and
appends a ten-dword C67D packet after the first completed display commit.
The CRC-only UPDATE now clears both core/window interlock masks, matching
Nouveau `corec37d_update`; the previous six-dword packet had inherited the
first paired commit's window interlock. A bounded C67D GET wait and decoded
FE exception readback precede ten 50 ms-separated PRAMIN snapshots of the
first 32 indexed entries. The distinct second-image window flip follows,
then another ten snapshots. Any
timeout retains all allocations. Successful x17 v249-v252 core exception
readbacks were `[0x83, 0, 0]`. GA102's published `NV_PDISP_FE_EXCEPT`
layout gives bits 11:0 as the last method offset and bits 14:12 as the
exception reason; the method offset may change on a healthy UPDATE. The
probe now checks reason zero and `EXCEPTERR` code zero, and saves complete
pre/post raw FE and USERD words even when a fault parks the epoch. On failure
it also reads the pinned CRC RAMHT descriptor and hash entry through PRAMIN.

The v256 x17 run proved the CRC notifier is active: entry 0 contained
`status=0x80000000`, compositor `0x0a27c0e0`, RG `0xa6d2678a`, and SOR0
output `0x8ad75d51`. The first-image sampling populated indices 0–28;
the first post-flip sample populated through index 31 with the same triple.
The old logger never inspected index 32 or later, so its remaining post-flip
samples cannot establish that the output stayed unchanged. The second window
notifier was only `BEGUN` (`0x40000000`) at the immediate receipt, so the
image flip had no confirmed completion at that point.

The next diagnostic carries the first-image **entry frontier** into the
post-flip phase, scans at most 128 entries, double-reads each newly published
entry, and logs one compact summary per 50 ms sample. Nouveau's
`nv50_crc_get_entries` uses nonzero output CRC as its publication sentinel.
The summary records fresh indices, first/latest compositor–RG–SOR triple,
whether any triple changed, and the alternate window notifier status.
Unchanged post-flip CRCs are evidence of unchanged output only if fresh
entries exist after the flip and its notifier reaches `FINISHED`; otherwise
the result remains inconclusive.

This is **not yet hardware validated**. The readback is diagnostic: a zero
entry can mean no frame written, a valid zero CRC, or a delayed first vblank.
The notifier header's finished bit may stay clear until the 2,047-entry ring
fills. Even nonzero entries cannot identify the intended bars without a
second deliberately different complete surface or same-pattern Linux oracle.
Concurrent GPU writes can make one eight-word PRAMIN entry snapshot torn.
Do not describe a CRC read as pixel correctness without these checks.

## References

- NVIDIA R535: <https://raw.githubusercontent.com/NVIDIA/open-gpu-kernel-modules/535.113.01/src/common/sdk/nvidia/inc/class/clc67d.h>
- Nouveau v6.13: <https://raw.githubusercontent.com/torvalds/linux/v6.13/drivers/gpu/drm/nouveau/dispnv50/corec57d.c>
- Nouveau v6.13: <https://raw.githubusercontent.com/torvalds/linux/v6.13/drivers/gpu/drm/nouveau/dispnv50/crcc57d.c>
- Nouveau v6.13: <https://raw.githubusercontent.com/torvalds/linux/v6.13/drivers/gpu/drm/nouveau/dispnv50/crcc37d.h>
- Nouveau v6.13: <https://raw.githubusercontent.com/torvalds/linux/v6.13/drivers/gpu/drm/nouveau/dispnv50/crcc37d.c>
- Nouveau v6.13 core UPDATE: <https://raw.githubusercontent.com/torvalds/linux/v6.13/drivers/gpu/drm/nouveau/dispnv50/corec37d.c>
- NVIDIA GA102 display register definitions: <https://raw.githubusercontent.com/NVIDIA/open-gpu-doc/master/manuals/ampere/ga102/dev_display_withoffset.ref.txt>
