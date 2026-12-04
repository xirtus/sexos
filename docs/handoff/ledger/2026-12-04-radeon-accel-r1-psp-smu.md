## 2026-12-04 — Radeon acceleration R1: PSP firmware loading and SMU messages (Strix Halo)

- New crate `crates/sex-gpu-amd-accel` (GPL-2.0-or-later OR MIT, no_std), the
  acceleration half of the Radeon driver; the display half stays in `sex-gpu-amd`.
- `psp.rs`: MP0 14.0.1 kernel-mode ring (C2PMSG_64/67/69/70/71/81), 64-byte ring
  frames, 1 KiB command buffers, fences; LOAD_TOC, SETUP_TMR (natural alignment
  check), LOAD_IP_FW with the RDNA 3.5 firmware types, AUTOLOAD_RLC, DESTROY_TMR,
  ring stop. `strict` decides whether a dirty response status fails.
- `smu.rs`: PMFW 14.0.x mailbox (MP1 C2PMSG_66/82/90), every PPSMC message,
  BUSY retries, version, feature mask, IMU GFX power-up, GFXOFF, GFX clock
  range, VCN/JPEG power, driver table address.
- `ucode.rs`: common firmware header, TOC files, v2 PSP/TA descriptor lists, all
  bounds-checked.
- R2 `firmware.rs` + `gfx.rs`: Strix Halo GFX/SDMA firmware load list in PSP
  order (SDMA TH0/TH1, F32 PFP/ME/MEC + JT, MES scheduler + KIQ code/data,
  IMU I/D or the platform's copy, RLC lists/IRAM/DRAM/P, RLC_G last), loaded
  through one staging buffer, then PMFW EnableGfxImu, then the RLC bootload
  wait (CP_STAT, RLC_RLCS_BOOTLOAD_STATUS). Fixtures carry the header values of
  the real linux-firmware files.
- Host gate `scripts/amd_accel_host_gate.sh` (in CI): simulated sOS and PMFW.
- Plan: `docs/RADEON_ACCEL_PLAN_2026_12_04.md` (R1-R6, H1 on the A14).
- Not run on hardware yet (the A14 has not arrived).
