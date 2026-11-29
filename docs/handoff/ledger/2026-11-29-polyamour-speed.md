# 2026-11-29 Polyamour speed (thread "Make Polyamour fast and polished")

Andreas: Polyamour on the x17 (test 49) is glitchy, slow and unresponsive.

Root causes (host profile at 1920x1080, callgrind + timers):
- Every pointer move redrew the whole window, including a full re-rasterize of the
  3D view (about 17 ms a move on a 4-core host), and the SexOS loop drew every queued
  move, so the view fell behind the pointer.
- Every render pass (vertex stage, bins, shading, cavity, outlines, lines...) ran on
  fresh `std::thread::scope` threads. On SexOS each start zeroes a 1 MiB stack, makes
  a TLS block and a kernel task: about 8 passes x 15 threads a frame on the x17.
- Outline / object-edge passes divided per pixel; rounded rects took a sqrt per pixel
  of the whole rect; Material Preview tone-mapped single-threaded and used libm atan2
  per background pixel, at full resolution while orbiting.

Changes:
- `sex_3d::pool`: process-wide worker pool (condvar wake, not a thread start);
  `parallel_for_each`, compositor rows and liquid `par_for` use it. Nested or
  concurrent calls fall back to scoped threads.
- Solid viewport image cached on (generation, camera, settings, frame, mode); scenes
  with Grease Pencil and live sculpt strokes always redraw.
- Row-wise outline/edge passes; `fast_atan2` for equirect lookups (< 2e-5 rad);
  `to_display8` split over cores with a fast log2 for AgX/Filmic (within 1 code value).
- Material Preview orbits at half resolution (full once the view stops).
- Polyamour SexOS loop keeps only the newest of a run of pointer moves and presents
  with `Window::frame` (no copy of the last frame into the page first).
- Ctrl+S on a never-saved scene opens Save As (gate updated: Enter takes untitled.poly).

Host numbers (1920x1080, 4 threads): pointer move 17 -> 3.3 ms, Solid orbit 16 -> 9 ms,
Material Preview orbit 73 -> 20 ms. Needs proof on the x17 before merge.
