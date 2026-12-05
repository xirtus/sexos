# 2026-12-05 Intel panel: receipt that proves the refresh, DisplayID timings

Thread "Drive the x17 laptop panel at 360 Hz", stage 1 groundwork.

What the x17 boot log (v345) showed: pipe A runs 1920x1080 on a 2000 x 1111
raster; the EDID base block lists only a 60 Hz mode (533.28 MHz, vertical total
4440); the measured refresh printed 0. Link M/N fits both 240 Hz on HBR2 and
360 Hz on HBR3, so the receipt could not say which one firmware lit.

Changes (no register writes added; takeover stays off on master):
- `sex_gpu_intel::timing`: DisplayID extension blocks (EDID tag 0x70), Type I
  (0x03) and Type VII (0x22) detailed timings. Layout per Linux
  drm_displayid.c and `drm_mode_displayid_detailed` (drm_edid.c).
- `sex_gpu_intel::plane::measure_refresh_mhz`: refresh from PIPE_FRMTMSTMP
  (0x70048, Linux i915_reg.h) over 16 frames. The old measurement used a timer
  wait that returns early when a message is waiting, hence the 0.
- `[display.intel.link]` gains link_khz (port PLL), pixel_khz (link M/N times
  link rate), stream_mhz and lanes. `[display.intel.edid.hex]` prints the EDID.
- Refresh control: the running mode falls back to the transcoder's own counts
  at the derived pixel clock when the EDID has no entry for it; "fastest"
  never picks a mode slower than the one running.

Next: x17 test image with `intel::TAKEOVER = true` on top of this, read the
receipt, then vblank interrupts and the flip API for Display.
