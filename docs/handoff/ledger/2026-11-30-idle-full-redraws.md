# 2026-11-30 Idle full-screen redraws: log the cause, stop unchanged tray commits

x17 (test 57, with #936) at idle: `[display.run.stats] ... frames=4 slow=2 max_ms=21
full=2 ... kpx=4147` — two whole-screen composites (~21 ms each) every ~3 s with
nothing moving. A pointer move that lands behind one waits a frame.

## Changes (sexdisplay)

- `[display.run.stats]` adds `full_op` / `full_pd`: what asked for the last full
  frame. The main loop notes the message (opcode, caller pd) whose handling
  first set `needs_full_redraw` in the drain; otherwise a code: 1 = after the
  drain (menu step, space slide settling, motion end), 2 = bitmap/lifecycle
  transaction, 3 = scale receipt, 5 = other (pending text, recording, capture).
- `program_tray::receive` (OP_TRAY_VIEW 0x2ED) returns `Change`: a commit that
  leaves the shown view unchanged repaints nothing (it used to force a full
  frame on every committed section); new bar icons that sit inside the bar
  repaint only the strip; menus, tips and cards still repaint in full.

## Next

Read `full_op` on the x17 (Spindle cuts lines at 110 bytes; the OTA thread is
wrapping `hw` lines). If another opcode shows up, give it the same treatment.

## `[display.app.pixels]` rate limit

A program painting every frame logged one line per frame (e.g. Zebra target=42
surface=359) and pushed everything else out of `hw`'s newest 64 KiB. Now a new
surface or size logs at once; the same picture again at most every 500 ms per
program row (`PIXEL_LOGGED`). The line keeps its exact shape (gates match it
ending at `h=`); `[display.run.stats] pictures=` still counts every picture.

Follow-up: a held-back `[display.app.pixels]` line is no longer dropped. Display remembers it and logs it
once its 500 ms pass (checked at the top of every loop), so a gate that waits for a fresh line after an
action still sees it when the program goes quiet right after (chastity_autofill_gate failed on CI).
