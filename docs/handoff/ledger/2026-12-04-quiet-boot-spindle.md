# 2026-12-04 Quiet boot: Spindle only, old BOOT text apps dormant

Andreas: every x17 boot showed the old console versions of Linen, Quil and the browser in light mode, then swapped to the new apps in dark mode.

Cause (x17 tether log, session 2026-12-04 04:56):
- The three BOOT text apps (servers/linen, servers/quil, the probe-only apps/kaleidoscope) were started and drawn on every boot, then minimized after 1.5 s of settling.
- They also ran their boot proofs and disk publishing: 75 Files calls from Linen and 105 from Quil. The Shell's settings read (0x2f0) waited behind them in Files' deferral queue, so the saved theme reached Display late.
- After the tidy, the boot focused Whorl, the old console (labelled "SPINDLE TERMINAL"), not Spindle.

Change (stacked on Codex's "retire legacy windows" + "paint with saved appearance"):
- `display_boot::quiet_desktop()` is cached, because CPUID exits to the hypervisor and callers ask from hot loops.
- Kernel: on a physical machine, the tasks of BOOT Linen and Quil stay dormant, as Kaleidoscope's already did. They keep their identity and grants. They run no proofs and send no disk traffic.
- Shell: boot starts the Spindle program once settings are current. Whorl opens only if Spindle has not started after 20 s. `[shell.boot.spindle]` records which one opened.
- Shell: on a physical machine, `open_quil/linen/browser_in_active_scene` start the Quil, Loom and Kaleidoscope programs, and the Linen snapshot transport is not polled.
- Whorl's banner says "WHORL RECOVERY CONSOLE".
- VMs keep the reference desktop that the gates drive.

Next: delete the BOOT Linen, Quil and Kaleidoscope services, after the shell split (#954).

ABI: `crates/sex-pdx/src/display_boot.rs` gains `quiet_desktop()` and the Display op `OP_REVEAL_BOOT_FRAME = 0x36b` (from the window manager only). `desktop_look` gains `SETTINGS_CURRENT = 1 << 33` on `OP_DESKTOP_LOOK` arg2. The pinned hash in `spec/abi_inputs.sha256` has been updated.
