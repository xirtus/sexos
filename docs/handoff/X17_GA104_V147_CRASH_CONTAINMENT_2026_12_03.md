# x17 GA104 ungraceful PD53 containment: v147 receipt

On December 3, 2026, signed SexOS v147 tested one intentionally ungraceful `sexgpu-nv` exit on the Dell x17 GA104M. This test proves fail-closed **containment**, not same-boot crash recovery. The service exited after two verified CE2 VRAM round trips, before VAS and memory-registration retirement and before GSP-RM unload. At that point channels had been stopped/freed, but the GSP generation, GPU virtual mappings, and pinned DMA backing were still live. No mid-pushbuffer or stuck-channel fault was injected.

## Build

- Branch `codex/ga104-retirement-integration`, commit `b4d00aa05` adds early quarantine latching and the default-off `diagnostic-copy-crash-after-fence` server feature.
- Signed v147 image SHA-256 `ef8335985d16677c796202223c2a3b1020b8c9fbe1bb45e7cdc77c4ab72f6c67`; parent is accepted v146 SHA-256 `57b874e30357edf15f79ba30844c08b5ee0dbcfad8f7373b84f12890cb7ee655`. The overlay replaced only the kernel and GPU server; 25 files remained unchanged. Release signature verification passed.
- Kernel ELF SHA-256 `a4a37154c39045a2f240dca8933857afa15263e056ba7555e02657a8c13ec06f`; diagnostic GPU server ELF SHA-256 `707c52fa7258af624b2505fafbebfaf45d0c5133068f674d9274568232a5711c`. The kernel build with `diagnostic-gpu-elf-swap` passed, and the signed image reached kernel entry and display heartbeat in QEMU without panic.

## Physical result

The x17 accepted v147 in slot B and booted its NVIDIA entry. The 64-byte and 3968-byte CE2 copies passed with `GP_GET=GP_PUT=1`, guard verification, and fence pairs `0x1/0x2` and `0x3/0x4`. The probe then logged `phase=after_copy passes=2 reset_verified=0 pool=retained` and exited PD53.

The kernel immediately logged `reason=gpu_reset_unverified` and quarantined PD53. It closed the service run, waited for workers to stop, disabled PCI bus mastering (`command=0x0402`, BM bit clear), and retained the 64 MiB VT-d pool at `0x50000000..0x53ffffff` in DID 7. Its custody receipt reported one requester, intact pool, zero loans/stuck pages/faults/page-zero reads/overflows/pending faults, and `reset_verified=0`. The sibling GPU audio function remained unleased, with bus mastering off and no pending PCIe transaction. The live `hw iommu.fault` query returned no fault lines.

A subsequent attempt to stream the v146 B ELF through Spindle Tether returned `hotswap: err ... code=1`; the kernel logged `reason=gpu_quarantined`. No new GPU epoch was granted. This is the expected refusal until a separate recovery path proves a full reset.

Compact boot-log evidence is in [x17_v147_crash_containment.txt](data/x17_v147_crash_containment.txt). The source session name and SHA-256 are recorded there. After the test, the x17 restarted into its normal accepted v147 profile. `hw files.update` reported healthy slot B, and `hw gpu.power` reported the RTX 3070 in D3cold with PEG resources off.

## Remaining boundary

This does not yet prove recovery from an ungraceful GSP generation. The next implementation needs a privileged survivor that can inspect GSP state, quiesce/retire live RM objects or run a verified reset, and only then release the quarantined DMA epoch. A forced failure during an outstanding DMA submission is a later test, after that recovery mechanism exists; the current kernel correctly refuses reuse.
