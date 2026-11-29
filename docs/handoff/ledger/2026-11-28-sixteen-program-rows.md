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

## Display frame cost no longer grows with the table (2026-11-28)

Raising Display's surface table from 32 to 48 slots slowed the web recorder gate's
browser from 9 camera pictures in 3 s to 4: every frame scrubbed, copied and scrubbed
again the whole table (about 19 KiB a slot, so megabytes a frame), which also pushed the
browser's work out of the shared caches. A timing run with the old sizes got 14.
`SceneSnapshot` now copies only bound slots (active, or with a surface or owner id),
remembers them in a 64-bit mask, and scrubs only those; a failed capture still scrubs
every slot. A frame now costs what the open windows need, whatever the table holds.

## `seeked` reports the time the seek landed on (2026-11-29)

The MSE gate's seek test saw `seeked 7.5` for a seek to 6.0 on this branch's slower
runs: Kaleidoscope sends a media report only when its loop comes round, and by then
playback had run on for a second and a half. The media element now keeps where a seek
landed and sends that time in the report that carries `seeked`, as other browsers give
`currentTime` as the seek target in the `seeked` handler. Later reports carry the
playing time again.
