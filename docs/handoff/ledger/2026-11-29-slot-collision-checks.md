# 2026-11-29 BOOT capability slot collision checks (stage 2 of "Programs without a fixed window count")

- `ProtectionDomain::grant_capability` prints `[cap.slot.collision] pd= slot=` when a BOOT grant
  (BootPhase::RegistryBuild) replaces a *different* capability in a taken slot. Re-granting the
  same domain to the same slot (Browser 0's close and route are both slot 43 -> domain 15) is not
  a collision. `insert_at` still overwrites; the line is a tripwire, not a policy change.
- `scripts/boot_time_gate.py` fails a boot that printed any collision line.
- `pixel_region` const-asserts Display's pixel views (600+k) clear text views (700+k) and every
  row's lifecycle slot (all live in Display's one table). Shell-side uniqueness was already
  covered by tests/app_catalog.rs (one allowed share: Browser 0 close/route 43).
- Why: adding rows (8->16, later unbounded) moved slot ranges by hand; a silent overwrite there
  would show up as a dead window rather than a boot failure.
