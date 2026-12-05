# 2026-11-29 `gpu nvidia on|off`: the RTX 3070 out of D3cold at run time

Stage 1 of `docs/handoff/NVIDIA_GPU_HANDOFF_2026_11_29.md` (power only; the driver start is stage 2).
- `sex_pdx::power::CTL_DGPU` (8): value = `DGPU_ON`/`DGPU_OFF` | index << 1. Queued for sexacpi like the
  thermal profile; the `PROFILE` right is enough. Kernel: 0 new lines (two match arms extended).
- sexacpi keeps each parked GPU's ACPI nodes (`Parked`). `gpu_on`: `_ON` for the port, then the GPU,
  then `DGPU_RESTORE`. `gpu_park`: `DGPU_PREPARE`, then the boot `gpu_off`. The QEMU gate's power cycle now
  uses the same two functions. Logs `[sexacpi.gpu] action=on|off ok= restored= answers= by=`.
- Spindle `gpu nvidia on|off|status` (status shows the newest `[sexacpi.gpu]` and `[gpu.power]` lines).
- x17-facing: prove on the x17 over the tether before merging.
