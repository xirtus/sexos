# 2026-11-29 Pointer moves coalesced in sex-app

- Symptom (x17 test 54/54b): cursor stutters/strobes over GUI apps (Tether app, Tatami
  sidebar), not over text Spindle. #880 cleared by bisect (54b still bad).
- Cause: apps sent a whole-window frame per pointer move. Tether set `dirty` on every event;
  Tatami repainted on each hover flip (sidebar hit gaps; fixed separately in #892).
- `sex_app::Window::poll` (and so `next`, `next_within`) folds button-free pointer moves (drags stay lossless: brush strokes, lasso) already queued
  behind a move into the newest one; the first non-move event is held, order kept.
- Tether: fixed in #920 (3c23e2a1); Tatami in #892.
- Still open: Display's cursor should not wait behind app frame uploads/composition.
- Display: while the Intel cursor plane shows the pointer (`HW_CURSOR_SCALE` != 0), a cursor
  move goes to the plane as the message is drained, not only when the next frame is drawn.
  The plane is register writes, no framebuffer publication. Still bounded by Display's loop:
  moves that arrive during a long composition wait for it.
- Sweep of apps/ for redraw-per-move: native apps draw on hover *changes* only (corset,
  shuttle, aftercare, store, monitor, talk, hookup, spreadeagle, gestalt, quil, jot, assuit).
  Tether (#920) and Tatami (#892, hit-box gaps) were the per-move/flip-flop offenders.
- x17 has no cursor plane yet (intel::TAKEOVER=false): the cursor is software, drawn in
  Display frames, so slow frames (54b: p95 34 ms, max 77) stall it. Boot-budgeted
  `[display.frame.cost]`/`[display.motion.start]` lines are spent at boot, so Display now
  prints `[display.run.stats]` once per 2 s window that had a frame >= 20 ms: frames, slow,
  slow_paced, max_ms, opens (+ last_open sid), app pictures (+ most frequent sid), cursor moves.
- ROOT CAUSE (Andreas: "better full screen, bad as a quarter tile"): every app picture
  (`pixel_region::OP`) set `needs_full_redraw`, so each app frame recomposited the whole
  desktop (wallpaper, every window's chrome and shadows) with the software cursor stuck
  behind it. A full-screen window covers all of that; a tile does not. Now a picture of
  the same size damages only that surface's rectangle (`text_damage`, plan "text"); a size
  change or the first picture still redraws in full.
