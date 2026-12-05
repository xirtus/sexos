# 2026-12-05: thirty-two program windows (stage 1 of removing the cap)

The program row cap goes from 16 usable rows (17 with the boot row) to 32 (33).
Hidden runs such as a self-build's `cargo -j` children and windowed programs share
them. This is the last raise the BOOT catalog allows: rows past this are made at
launch instead of at BOOT (plan "Programs without a fixed window count", stages 4-7,
with the kernel's program manager work).

- `app_catalog::INCARNATIONS` gains Program ordinals 17-32, spelled out like the
  earlier rows because several gates parse the catalog source: targets 64-79, surfaces 375-390, Shell slots 472-535 (lifecycle, close,
  activation, route). Catalog COUNT is 61 of the 64 the presentation, text-region
  and native-pixel masks allow; the incarnation-policy gate adds three synthetic
  rows on top, so 61 is the ceiling while those masks are one `u64`.
- `launch::MAX_RUNS` 16 -> 33, one per program row; Shell asserts the two agree.
  Shell `ATTACHED_RUNS` follows `MAX_RUNS` instead of a literal 16.
- Display `MAX_SURFACES` (48) and Shell `MAX_FRAMES` (40) stay: at 64 surfaces Display's
  per-row run table (`RowWinners`) passes its reviewed 8 KiB stack bound. So about 40
  windows show at once; the other rows serve hidden runs. Stage 2 resizes these tables.
- Kernel code is unchanged: program tenancy rows, views (now 31 of 64), pixel,
  text and sound regions all follow the catalog.
- Goldens updated: catalog rows 61, desktop surfaces 99, app surfaces 98,
  Files terminal lanes 61, Shell lifecycle capacity roster 61.
- Kernel `self_wait::BOOT_MAIN_CAPACITY` 64 -> 128: every BOOT main task (services
  plus all 61 catalog rows) is registered for timed waits at BOOT, and 64 slots
  panicked with `BOOT_SELF_WAIT_INVENTORY`. The timer visits at most 128 slots.
  Self-wait pin, host gate controls and log-checker bounds follow.
