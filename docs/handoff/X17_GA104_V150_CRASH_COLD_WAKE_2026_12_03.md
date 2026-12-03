# x17 GA104 post-crash cold wake: v150 hardware receipt

Signed SexOS v150 adds a narrow recovery wake gate after the v149 crash power cut. It keeps the old PD53 DMA generation mapped and quarantined. The test proves one crash → cold cut → wake → cold cut sequence on the same boot; it does not start a replacement GPU driver.

## Build and boot

- Branch `codex/ga104-retirement-integration`, source commit `bedd893ca`.
- Signed image SHA-256 `711322216d7352853df7425856f12d3a551eb24cb245f6b1f424219332c5ac07`, using accepted v149 as parent and replacing only the kernel and SexACPI (the same v147 crash-probe GPU ELF is recorded in the overlay). The other 24 boot files were unchanged.
- Kernel and SexACPI release builds passed; the overlay verified the higher-half ELF layout. QEMU UEFI reached kernel entry, SexACPI ready, and display heartbeat without panic. The x17 accepted v150 in slot A.

## Physical result

The NVIDIA entry booted R535 GSP-RM, completed both guarded CE2 VRAM copy passes, then deliberately exited PD53. The kernel retained its 64 MiB VT-d pool and qualified the power cut with zero loans, stuck pages, faults, page-zero reads, overflows, or pending fault. The first `gpu nvidia off` confirmed both NVIDIA functions absent and recorded cold generation 1.

Before running ACPI `_ON`, SexACPI requested `DGPU_RECOVERY_WAKE_READY`. The kernel required the cold generation, both saved PCI functions still absent, the crashed PD53 containment state, and a fresh intact/quiet VT-d custody observation. The wake succeeded: `01:00.0` returned as `10de:24dd`, `01:00.1` as `10de:228b`, and the saved headers restored. The old DMA pool remained quarantined; there was no GSP reboot or new driver epoch.

A second `gpu nvidia off` succeeded and advanced the cold generation to 2 with both functions absent again. The x17 then restarted to its accepted v150 normal profile, with the Intel display and Tether working. Selected raw lines and full session hash are in [x17_v150_crash_cold_wake.txt](data/x17_v150_crash_cold_wake.txt).

## What remains

The next gate must retire the old DMA generation only after the physical cut, invalidate and rebuild VT-d requester context, verify PCI/BAR and masked MSI state after wake, and then admit a fresh PD53 ELF with a distinct GPU epoch and copy fences. v150 leaves quarantine in place and does not claim same-boot crash recovery. HDMI scanout remains deferred until a monitor is connected.
