# 2026-11-29 Pointer crossing between windows: hover bands, cursor-only compare

Andreas (x17): Moan alone is smooth now, but the pointer lags when it moves
between Moan and Spindle. Builds on #933 (run stats, per-window app pictures).

## What crossing cost

Shell's `update_frame_hover_at` sends `OP_SURFACE_TAB_INFO` (0xFD) for the window
the pointer left and the one it entered. Display damaged each window's whole
grown rectangle into one `geom_damage_rect`, and `Damage` keeps one bounding box,
so two side-by-side windows became a box over both: about a full-screen
composite in software, every time the pointer crossed a window edge or a frame
light. Hover changes only the title bar and rim (`window_palette(.., hovered)`,
title alpha, light rings); the body and shadows don't depend on it.

Every software cursor frame also paid for `changed_rows`: it read both whole
frames (front and candidate) to find the few cursor rows that changed.

## Changes (sexdisplay)

- 0xFD: when only `SURFACE_CHROME_HOVER_LOOK` bits change, the window's top band
  (title height) and its left, right and bottom bands (`px(12)`, past the
  10 px corner radius) go into `damage::Bands` instead of the whole window.
- Frame plan: if the bands are the only content damage (pending plan is
  None/Settle/Cursor and no typed text completion is waiting), `damage::sparse_set`
  and `raster_damage` paint band by band (`sparse_for` only matches when the plan's
  rectangle is exactly the bands' bounds). Otherwise the bounds join as before.
- `frame_output::Preparation::limit_rows` + `changed_rows_within`: a cursor-only
  frame (no recording marker, magnifier or lock screen) compares only the old
  and new arrow rows. Full preparations ignore the limit.
- `[display.run.stats]` now also prints frame kinds (full/area/damage/cursor_only),
  kpx written, hover changes and their band pixels, and pointer wait
  (`wait_avg`/`wait_max` ms from a cursor move arriving to the next published
  frame). Printed when a frame was slow, a pointer waited 8 ms or more, or hover changed.

## Reading it on the x17

`hw TEXT display.run.stats` while moving between Moan and Spindle. Before: a
crossing showed as `damage` frames with large kpx. After: `hover_px` a few
thousand per crossing, `wait_max` should stay at a frame or less.

## Tests

`scripts/display_surface_groups_gate.sh` (new Bands test),
`scripts/display_frame_output_host_gate.sh` (store cases 9 -> 10: limited partial).

## Tether app (x17 feedback 2026-11-29 23:13Z)

Andreas: Moan and Polyamour better, Tether still a bit laggy. On master the Tether
app set `dirty` for every event, so each pointer move redrew its whole window and
sent a full-window picture. Plain moves (no button) now don't redraw. Same change
#920 carries; it is here so it doesn't wait on that draft.
