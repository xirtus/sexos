# 2026-12-05 Full-screen frame cost, stage 1

x17 v343 measured Display at 19-64 ms per full-screen frame ([display.frame.cost],
/mnt/project-files/hdmi-pace-run3c-lines.txt). On the video frames (plan=text,
kpx=2019) 80-85% of render_kcyc was decor_split pixels: shadows and corner arcs
of windows lying under the full-screen window, computed pixel by pixel only to
land on covered pixels.

Changes (Display only, no ABI change, no DSF2 change):
- decor: gather notes the first opaque, unfaded window filling the work area
  (`cut`); rows at or below it skip every window under it. Output is identical:
  under a fully covering window with square corners only windows above it
  (the focused one) can shade or show through.
- publish_frame: an unchanged row is skipped with one slice compare; normal
  output (no night light, no dim) is one block copy per row instead of a
  volatile store per pixel.
- text_run: a program page row is a block copy plus a vectorised alpha mask
  instead of a volatile load per pixel.
- [display.frame.cost] gains `parts=prepare/strip/passes/back/publish` (kcyc):
  output store prepare, SilkBar strip rows, overlay passes after the body,
  output buffer wait + catch-up copy, whole publication (back included).

Next (stage 2): direct scanout of one full-screen program page (no compose,
no copy), aimed at the 360 Hz panel (2.78 ms a frame).
