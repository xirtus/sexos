# 2026-11-28: sixteen program windows (stopgap)

The program window cap goes from 8 to 16. This is a stopgap until program
domains are made at launch instead of at BOOT (see the runtime program slots plan).

- `app_catalog::INCARNATIONS` gains Program ordinals 9-16: targets 56-63,
  surfaces 367-374, slots 440-471 (lifecycle, close, activation, route).
  Catalog COUNT is now 45 of the 64 the presentation masks allow.
- `text_region::DISPLAY_FIRST_SLOT` moves from 200 to 700, so display text
  slots cannot collide with the new lifecycle slots. A const assert checks this.
- Display `MAX_SURFACES` 32 -> 48. Shell `MAX_FRAMES` 24 -> 40. Shell
  `PROGRAM_KEYS` and Display `PROGRAM_TITLES` are sized from the catalog's
  Program count, so the next raise only touches the catalog.
- The display scene host gate runs its test binary with a 32 MiB stack,
  because the larger scene snapshot overflowed the default 8 MiB test stack.
- Goldens updated for 45 catalog rows and 83 desktop surfaces.
