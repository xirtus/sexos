# x17 internal-panel 360 Hz render-offload path

## Evidence boundary

The physical x17 Linux R535 capture in commit `d05ad0960` identifies Intel
`8086:9a60` at `00:02.0` and NVIDIA GA104M `10de:24dd` at `01:00.0`. i915
replaces simpledrm, becomes `fb0` and the primary DRM device. Nouveau starts
later as another DRM device but, with no powered external sink, reports
`Cannot find any crtc or sizes`. This proves that the internal firmware
framebuffer used in that capture is owned by the Intel display engine; it does
not by itself preserve the connector sysfs name, EDID bytes, or 360 Hz mode.

The powered LG work proves a distinct GA104 HDMI path. It must not be used as
evidence that GA104 owns the laptop eDP link. Direct NVIDIA-to-internal-eDP
scanout remains prohibited until a same-boot connector/encoder/CRTC capture or
platform mux evidence joins the internal panel to GA104.

## What is measurable now

GA104 CE2 and GR work is independent of which display engine scans out the
result. Offscreen GR completion, CE2 copy fences, bytes, and elapsed ticks can
therefore be measured on the 60 Hz LG or with no connector. Intel scanline,
vblank count, underrun state, EDID modes, and measured internal refresh can be
qualified independently. Neither result alone proves a 360 Hz rendered frame
reached the panel.

At 1920x1080 XRGB8888, one frame is 8,294,400 bytes. A full-frame copy every
360 Hz frame requires 2,985,984,000 bytes/s (2.781 GiB/s) and must finish
inside 2,777.78 us before accounting for render, synchronization, composition,
and vblank scheduling. `scripts/x17_360hz_budget.py` records this necessary,
not sufficient, timing gate. The current 34-strip CE2 desktop upload has a
fence and producer wait for each strip, full-frame conversion and hashing, so
it is instrumentation for a bound, not yet a viable 360 Hz presentation path.

## Staged architecture

1. Keep sexdisplay as the sole scene, cursor, and presentation owner. Do not
   run an NVIDIA compositor beside an Intel compositor.
2. Qualify Intel-only internal scanout at the EDID's exact 360 Hz mode. Record
   connector/encoder/CRTC, EDID hash, mode clock/totals, vblank deltas, FIFO
   underruns, and visible cursor motion. Refuse a same-raster M/N shortcut
   unless the panel EDID and measured mode actually match it.
3. Qualify GA104 GR offscreen rendering and CE2 completion without making a
   scanout claim. Measure steady-state render-to-fence and bulk transfer time;
   exclude first-frame readback and debug logging.
4. Add one explicit render-offload handoff: NVIDIA renders into its back
   image, a fence publishes completion, and one bounded copy updates the
   inactive Intel-owned scanout image. Intel vblank flips it. Cursor is either
   composed once by sexdisplay or owned by the Intel hardware cursor, never
   drawn independently on both GPUs.
5. Start with damage rectangles. A full CPU/coherent bounce at 360 Hz is only
   a bring-up reference. The practical target is peer-visible/imported pages
   or a bounded DMA path into Intel scanout storage, with format, pitch,
   cache-coherency, VT-d ownership, and fence lifetime made explicit.
6. Join receipts by frame ID: input/scene epoch, GR fence, copy fence, Intel
   vblank/flip, underrun status, and dropped/superseded frame count. Only that
   chain can support a 360 Hz end-to-end claim.

Direct GA104 eDP modesetting is a separate branch, permitted only if the
hardware route is positively proven. The present evidence instead supports
Intel scanout with NVIDIA render offload.
