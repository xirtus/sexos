# x17 GA104 same-boot ELF replacement: v146 hardware receipt

On December 3, 2026, the Dell x17 (GA104M `10de:24dd`) completed an **A → B → A replacement of the `sexgpu-nv` ELF within one NVIDIA SexOS boot**. Each image started a new R535 GSP-RM firmware epoch and completed a 64-byte and a 3968-byte CE2 VRAM round trip. This is a diagnostic feature; it does not establish crash recovery, HDMI scanout, graphics, or compute support.

## Build and admission

- Source branch: `codex/ga104-retirement-integration` at `e9d5b171d`. Kernel feature `diagnostic-gpu-elf-swap`; server features `diagnostic-copy-elf-swap` for A and `diagnostic-copy-elf-swap-b` for B.
- Signed v146 OTA image SHA-256 `57b874e30357edf15f79ba30844c08b5ee0dbcfad8f7373b84f12890cb7ee655`. Its parent is accepted v145 SHA-256 `d1e7648339d4c0845740bfd33c97ae29dbbea2fda84137c2a906a9295c862189`. The overlay changed only `servers/sexgpu-nv`; 26 other boot files were unchanged. `sexos-release verify` accepted version 146.
- v146 A ELF SHA-256 `c0d32565750c6f48b39ad60e5bef6bd1e0e19dac7e1ced04f06ed2ade52eef52`; B ELF SHA-256 `18a762054bf9e31928cc821f6a67c5e378b3aaca46ab4b9f0e77927ee81cdc28`.
- QEMU UEFI normal-profile boot reached `boot.kernel_entry` and `display.heartbeat` with no panic. The x17 accepted v146 in slot A before the NVIDIA entry was selected.
- v145 first demonstrated A→B GSP boot but B's copy stopped at `boot VRAM reservation requires the initial driver epoch`. v146 now requires the PD53 service incarnation to equal the kernel's post-FLR admitted GPU epoch before reserving host VRAM. The kernel validates PCI/BAR0 state, VT-d custody, zero fault counters, and masked MSI rearm after the old task and workers stop.

## Sequential live observation

| Image | GPU epoch | GSP-RM | 64-byte CE2 copy / terminal fence | 3968-byte CE2 copy / terminal fence | End state |
| --- | ---: | --- | --- | --- | --- |
| A | 1 | ready | `0x1` / `0x2`, guards verified | `0x3` / `0x4`, guards verified | GSP unload, FLR, VT-d reattach; swap-ready for epoch 2 |
| B | 2 | ready | `0x5` / `0x6`, guards verified | `0x7` / `0x8`, guards verified | GSP unload, FLR, VT-d reattach; swap-ready for epoch 3 |
| A | 3 | ready | `0x9` / `0xa`, guards verified | `0xb` / `0xc`, guards verified | GSP unload, FLR, VT-d reattach; swap-ready for epoch 4 |

The host streamed B and then A over the legacy Spindle Tether `push-server` path. Each push returned `hotswap: ok sexgpu-nv pd=53`, and the subsequent `hw nvidia.swap` showed the correct image variant and kernel epoch. For every copy the live `hw nvidia.copy.vram` readback showed `GP_GET=GP_PUT=1`, the expected fence, `guards=verified`, and `pass_complete`. The live `hw iommu.fault` query returned no fault lines. The first epoch's VT-d samples reported DID 7 with zero drained faults, page-zero faults, other faults, and unit overflows. The post-copy and post-reset gates were exercised before each replacement. Log-head plus newest-tail selection on `hw` can omit middle-of-run lines later, so the A, B, and final A receipts were checked sequentially while each was current.

The Tether app's direct `sexos_hotswap` RPC returned `kernel_denied`; the kernel accepts the call from Spindle/Shell PDs, and the existing legacy Spindle `push-server` path succeeded. This is a control-client routing issue, not a GPU failure.

After the run, the x17 restarted into the normal v146 profile. `hw files.update` reported accepted v146 and healthy slot A. `hw gpu.power` reported the RTX 3070 in D3cold with its PEG resources off. No powered HDMI monitor was connected, so display output remains untested.

## Next boundary

The replacement path has been proven after orderly GSP unload and qualified FLR. The next independent test is an ungraceful PD53 failure with the old DMA pool held in quarantine until GPU idle/reset is proven; that should be scoped separately from HDMI and full graphics bring-up. Before that test, retain a normal-profile fallback and capture complete middle-of-run kernel receipts rather than relying only on `hw`'s head/tail view.
