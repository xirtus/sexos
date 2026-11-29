# 2026-11-29 Program-row slot collision checks (stage 2 of "Programs without a fixed window count")

- Finding: every BOOT grant for a program row already refuses a taken slot with a panic
  (`APP_GRANT_SLOT_OCCUPIED`, `APP_PAGER_SLOT_OCCUPIED`, `BOOT_REGION_SLOT_OCCUPIED`,
  `BOOT_SUCCESSOR_SHELL_COLLISION`), and tests/app_catalog.rs already checks Shell's row slots
  are unique (one deliberate share: Browser 0 close/route 43 -> domain 15).
- A kernel-wide "grant replaced a taken slot" tripwire was tried and dropped: BOOT replaces
  slots on purpose (SLOT_SEXT placeholder from grant_initial_rights replaced for Kaleidoscope
  and Bell in init.rs), so it fired on good boots.
- Added: sexdisplay main.rs const-asserts Display's pixel views (600+k) clear its text views
  (700+k) and every row's lifecycle slot, so moving a range fails the build, not the boot.
