# 2026-12-05 Hybrid graphics H1: the broker wakes a dormant GPU driver

Plan: https://claude.ai/artifact/Wy8CYsHLHGbKHqNrJvJEKz (stage H1, broker side).

- `sex_pcipm::handover::Table::power_cut` gives the whole group ONE new generation
  (past every row's own), and `power_restored` returns it. `FW_DGPU` `DGPU_RESTORE`
  answers it in word 3.
- `sex_pdx::nvidia_gpu::{WAKE_OP, WAKE_VERSION, WAKE_STARTED}` (same values as the driver
  branch) and `ACPI_SLOT` 63: BOOT grants sexacpi a route to PD 53 when both run
  (`[boot.gpu.wake.route]`).
- sexacpi sends `WAKE_OP(version 1, generation, 0)` after every successful power-on and
  logs `[sexacpi.gpu.wake] at= generation= answer=`. No route: answer is an error, nothing else changes.
- `CMDLINE=gpu=dormant`: the NVIDIA driver runs but the GPU starts parked (its leases
  enrolled parked), so the broker owns its power from boot.

Not here: the driver's dormant gate and clean release (driver thread), the boot entry
that loads sexgpu-nv with `gpu=dormant` (after the gate reaches master), x17 proof.
