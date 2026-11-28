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
- Machines with less than `pixel_region::ROOMY_BYTES` (1.5 GiB) free at boot give
  pixels to the first `SMALL_MACHINE_ROWS` (8) program rows only, and Shell offers
  rows past 8 only when program memory is at least 2 GiB. The 512 MiB and 1 GiB QEMU
  gates otherwise lost about 44 MiB to eight idle windows (leak gate `no_memory`,
  heap gate under twice the RAM). Lazy pixel pages (plan stage 3) lift this.
