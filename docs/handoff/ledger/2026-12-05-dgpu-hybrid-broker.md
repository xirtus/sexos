# 2026-12-05 RTX 3070 hybrid graphics: power broker, `_ON` fix, firmware dump

Plan: https://claude.ai/artifact/24vBb3sHXASRYTQouWyEyc (stages 0-5; thread "Switch the RTX 3070 on and off live").
- x17 probe on v325: boot park works, `gpu nvidia on` failed (`no_answer`). `PG00._STA` still reads 1 after
  `PG00._OFF`, and power-on only ran `_ON` for resources whose `_STA` read off, so `_ON` never ran. sexacpi now
  remembers every resource it ran `_OFF` on (`Parked.cut`) and runs `_ON` for those whatever `_STA` says, as
  Linux does. Steps log as `[sexacpi.gpu.on] ... pm= lnkctl= lnksta= steps:`.
- If the GPU still does not answer and the root port's Link Disable bit is set, sexacpi clears it, retrains and
  asks the kernel to restore once more (`[sexacpi.gpu.on.retry]`).
- `gpu nvidia aml` logs the bytecode of the port's and GPU's `_PS0/_PS3/_PR0/_PR3` and each power resource's
  `_ON/_OFF/_STA` (`[sexacpi.aml] name= at= hex=`).
- Broker: `sex_laptop::dgpu_policy` (host tests: `cargo test -p sex-laptop --lib dgpu_policy`), run by sexacpi
  every pass. Modes auto (default) / on / off. ABI: `CTL_DGPU` value = mode | index << 2 (index moved from bit 1;
  only index 0 was ever sent), new `CTL_DGPU_USE` (9) = use kind | count << 2. Kernel: two match arms widened.
- Spindle `gpu nvidia auto|on|off|status|aml`. Start/Release/Revoke are logged only until the driver (stage 3)
  and the kernel lease release (stage 1) exist.
- v327 probe: `PG00._ON` fails (ok=0, `_STA` stays 0), `PEG1._PS0` and `PEGP._PS0` fail too, root port link reads
  active x8 (lnksta 0x3084) yet the GPU never answers. Every failing `_PS0/_PS3/_ON/_OFF` now logs its AmlError,
  and `gpu nvidia aml` follows the names each power method uses two levels down (methods, fields with their
  regions) under `[sexacpi.gpu.aml]`.
- `gpu nvidia aml N` writes page N (250 lines, ~50 KiB) of the dump, since the readable log is its first 512 KiB plus newest 64 KiB; the last line gives the page count.
- `CTL_DGPU_USE` kind is 3 bits (count 0..31): kind 4 = programs launched to run on the GPU (Sexport games, "Use the RTX"), kept across a driver restart. Render offload (RTX renders, Intel scans out the 360 Hz panel) is the default panel path; Dell DDS panel switching later.

## AML method stack (v330 finding)

v330 showed `PG00._ON` and `PEG1._PS0` failing with `InvalidOperationOnObject { op: LogicalOp,
typ: Uninitialized }`. `_PS0` is two `If (X == One)` lines and cannot fail by itself: the vendored
interpreter kept one method stack for all evaluations and never emptied it when a nested method
failed (boot `_OFF` had already failed, resources_off=0), so the next method to finish resumed a
stale caller. Fixed in vendor/acpi-6.1.1 (SEXOS_CHANGES.md); host test
crates/sex-laptop/tests/dgpu_aml.rs reproduces it (fails before, passes after). The first-hand
error in the boot `_OFF` / runtime `_ON` path will show in the next x17 log.
