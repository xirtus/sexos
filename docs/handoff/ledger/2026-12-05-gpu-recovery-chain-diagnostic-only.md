# The GPU reset and recovery chain is built only into diagnostic kernels (2026-12-05)

Kernel half-size work, stage 2b, on the GPU branch (base 79f703bf).

## What changed

One new kernel feature, `diagnostic-gpu-recovery`. Every existing
`diagnostic-gpu-*` feature turns it on. Without it the kernel does not contain:

| Moved to `kernel/gpu-recovery/` | From | What it is |
|---|---|---|
| `reset_chain.rs` | `pci_command.rs` | `QUERY_PCIE_STATUS`, `QUERY_BAR0_POST_UNLOAD`, `QUERY_FLR_BEGIN`, `QUERY_FLR_PCI_AFTER`, `QUERY_FLR_RESTORE_BARS`, `QUERY_FLR_VTD_REATTACH`, `QUERY_FRESH_EPOCH`, the BAR3 page ops, ELF-swap admission, the FLR attempt state |
| `iommu_requester.rs` | `iommu.rs` | VT-d requester detach and reattach after a reset |
| `msi_rearm.rs` | `device_irq.rs` | masked MSI re-arm after a reset |
| `survivor.rs` | `hal/dgpu.rs` | survivor readback after a cold wake (was behind `cfg!(diagnostic-gpu-elf-swap)`) |
| `bar0_boot_adapter.rs`, `bar3_page.rs` | `kernel/src/gpu_*.rs` | whole files |

The code is moved, not rewritten: each file is a child module of the file it
came from (`use super::*`), so it sees the same private items as before.

## What an ordinary kernel still does

- `QUERY_BARS`, `QUERY_BOOT_CONSOLE`, `QUERY_BOOT_FRAMEBUFFERS_DISJOINT`,
  `QUERY_CURRENT_EPOCH`: unchanged. Without the chain the firmware epoch of a
  boot is always 1, which is what it returned before any reset attempt.
- Crash containment of the GPU service (bus master off, quarantine, the
  containment/sibling/DMA custody receipts, power-cut qualification): unchanged.
- The chain's operations now answer `DENIED` (the generic refusal of
  `identity`). No shipped driver build calls them: the working HDMI image
  (`scripts/image66_rtx_review.sh`) uses only the four queries above (checked by
  the driver thread from source, 2026-12-05).
- A staged GPU service swap is refused as before (`gpu_reset_unverified`).

## To reproduce the old receipts

Receipts v143 (second GSP epoch, VT-d detach/reattach), v146 (ELF swap) and v233
(survivor) need a kernel built with the matching `diagnostic-gpu-*` feature,
for example `--features diagnostic-gpu-elf-swap`, next to the driver's own
diagnostic features.

## Why not a recovery service yet

A service-driven reset needs generic kernel calls for FLR, requester detach and
a reset epoch, and their behaviour must rest on a reset reference capture. That
capture is on the not-captured list
(`X17_GA104_R535_NEXT_ORACLE_CAPTURE_2026_12_02.md`), so this step changes no
behaviour and only stops ordinary kernels carrying the research code.

## Checked

- Kernel `cargo check` with: no features; `diagnostic-gpu-recovery`;
  `diagnostic-gpu-bar0-boot-window`; `diagnostic-gpu-elf-swap,diagnostic-gpu-bar3-page`.
- `python3 -m unittest discover -s scripts/tests`: the same 14 tests fail as on
  the base commit (none new); `fuzz/models` pass.
- Kernel 36,518 to 35,011 formatted code lines; budget 35,100.
- Not run: QEMU, x17.
