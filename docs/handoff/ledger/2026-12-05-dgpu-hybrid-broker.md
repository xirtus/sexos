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

## v331: firmware methods run, GPU still silent

v331 proved the stack fix (PG00 power-on steps ran without AML errors) but the GPU never answered.
The log showed why the on-path skipped PG00._ON: boot `PG00._OFF` had returned an error (resources_off=0),
so PG00 was not in `cut`, `_STA` read 1, and `_ON` was skipped ("PG00=on"). The error text itself was lost
because the x17's log viewer cuts long lines. Now: every `_OFF`/`_ON` step gets its own
`[sexacpi.gpu.step]` line, a failed `_OFF` still puts the resource in `cut` (PGOF drives its GPIOs first,
so a failure can leave the power half cut), and `[sexacpi.gpu.fw] phase=before_off|after_off|before_on|after_on`
logs what PGON/PGOF branch on (TDGC, OSYS, P1GP, OPCE, DGPS, S1B1, P1VI/IVD1, GPIO pads, PG00._STA)
and the power/reset GPIO output levels via `\_SB.GGOV`.

## v332: PG00._OFF and _ON fail inside a helper

v332 steps: boot `PG00._OFF sta=1 ok=0` and `PG00._ON ok=0`, both "LogicalOp on Uninitialized". Firmware
state: P1GP=1, TDGC=0, OSYS=0x7e2, so both take the PGOF/PGON path; S1B1 goes 0->1 and VEID reads 0xffff
after `_OFF`, so RTDS (L2/L3 entry) ran and the error came later (PGSC->SPCO, GPPR->SGPO, DIWK). The helpers
live in other tables and the first dump stopped two calls deep. Now the interpreter records where a failed
evaluation stopped (`take_last_error_site`: method + byte offset) and every failed step logs `at=`;
`gpu nvidia aml 32..` dumps SGPO/SGPI/SPCO/RTDS/DIWK/SAVR/RTEN three calls deep.

## v333: the failure is `\MDBG+78` = `If (Local0 == Zero)` after `Local0 = Acquire (MMUT, 1000)`

Decoded from the v333 dump: MDBG (the firmware's debug print, called from PGON/PGOF's helpers) stores
`Acquire (MMUT, 0x3E8)` in Local0 and compares it at byte 78. The interpreter's Acquire produced no result.
Fixed; test `acquire_answers_whether_it_timed_out` in crates/sex-laptop/tests/dgpu_aml.rs (fails before).

## v335: `\MDBG+137`, then a host test with the x17's own bytes

v335 failed at `\MDBG+137` (`Mid (Local1, 0, 31, AAAA)`: "Mid on String"). Instead of another round trip per
gap, crates/sex-laptop/tests/x17_dgpu_power_aml.rs now runs the laptop's real method bytes (dumped by
`gpu nvidia aml`, pages 0-2 and 32-33: PG00._ON/_OFF, PGON, PGOF, CCHK, GPPR, SGPO/SGPI, SGOV/GGOV, SPCO, MCUI,
IPCS, MDBG, RTDS, RTEN, DIWK, ...) over a support table with the values `[sexacpi.gpu.fw]` reported. It
reproduced the x17 error exactly and then found two more behind it: a String could not be stored into a field
(MDBG's 256-bit debug line), and `LNot` was started with two operands (`If (!IBSY || ...)` in IPCS). With the
fixes the test cycles off/on four times and checks the power and reset GPIO pads, PG00._STA, the EC flag, the
subsystem ID write-back and MDBG's debug line. tests/aml_ops.rs covers the operator families generally.

## v338: proven on the x17

test/x17-338 (7a7cf2a4) with all eight commits: boot `PG00._OFF sta=0 ok=1` (power GPIO 1->0, reset 1->0);
`gpu nvidia on`: `_ON ok=1 sta=0>1`, GPIOs back to 1, `[gpu.power] action=on ok=1 cold=1 waited_ms=0`,
`[sexacpi.gpu] ok=1 restored=1 answers=1`; `gpu nvidia off`: `_OFF ok=1` again. Battery, AC, lid and
brightness readouts unchanged by the `LNot` fix; touchpad `mode=poll reason=no_line` as before (v330 had it).
Log: /mnt/project-files/gpu-probe-v338.txt.
