# x17 GA104 crash power cut: v149 hardware receipt

Signed SexOS v149 tests the first physical retirement step after an ungraceful PD53 exit. It does **not** admit a replacement GPU driver or free the old DMA pool. The x17 is back on its accepted v149 normal profile with the RTX 3070 parked in D3cold.

## Build and boot

- Branch `codex/ga104-retirement-integration`, source commit `cd3fa9203` (including the sibling-function custody check in `3b8e8e9bf`).
- Signed image SHA-256 `615141a21da9f34605a024647b61f619f63ba25a23a35f0c699e2e447b28fe51`. The overlay used accepted v148 as parent and replaced only the kernel, SexACPI, and the previously proved v147 crash-probe GPU ELF; 24 other boot files were unchanged.
- Kernel and SexACPI release builds passed. The overlay rejected lower-half or mixed-permission kernel load segments; QEMU UEFI reached kernel entry, SexACPI ready, and display heartbeat without panic. The x17 accepted v149 in slot B.

## Physical sequence

1. `boot once nvidia` selected the NVIDIA entry on v149. The recovery power handle was enrolled without parking the running GPU.
2. R535 GSP-RM booted and CE2 completed guarded VRAM round trips of 64 and 3968 bytes. The diagnostic GPU service then exited while retaining its GSP and DMA generation.
3. The kernel quarantined PD53, stopped bus mastering, observed no pending PCI transaction on either `01:00.0` or `01:00.1`, and retained the intact 64 MiB VT-d pool. The receipt had zero loans, stuck pages, faults, page-zero reads, overflows, and pending faults. It published `gpu_power_cut ready=1`; this is **eligibility for power-off only**.
4. `gpu nvidia off` ran the x17 ACPI `_PS3`/`_OFF` path. The kernel recorded `cold=1 generation=1 group_gone=1 functions=2`; both the GPU and NVIDIA HDA sibling stopped answering PCI config. Tether and the Intel-driven desktop remained responsive.
5. A later `gpu nvidia on` request was refused with `reason=recovery_cut_one_way`, before any ACPI `_ON`. The next normal boot was accepted and parked the GPU again.

Selected raw lines and the SHA-256 of the full Tether session are in [x17_v149_crash_power_cut.txt](data/x17_v149_crash_power_cut.txt).

## Remaining recovery boundary

The v149 power cut is not a DMA-retirement receipt or a fresh GPU epoch. The old 64 MiB pool remains quarantined for the rest of that boot. Same-boot crash recovery still needs an explicit post-cut gate: retain old mappings until the cut is confirmed, detach and invalidate the old VT-d requester context, restore PCI/BAR state after a controlled wake, rearm MSI masked, reattach the correct DMA domain, prove clean counters, and only then restart a fresh PD53 ELF. A failure at any step must leave the old generation quarantined. Powered HDMI output remains deferred until a monitor is connected.
