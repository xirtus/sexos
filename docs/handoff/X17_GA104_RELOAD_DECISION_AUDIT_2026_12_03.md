# x17 GA104 reload decision: graceful swap versus crash survivor

Source reviewed at integration commit `0975739a4`. This audit separates the
proved same-boot replacement from recovery after a dead GPU protection domain.
It does not authorize another reset, a new driver owner, or DMA reuse.

| Transition | Physical evidence | Current decision |
| --- | --- | --- |
| Orderly A → B → A | [v146](X17_GA104_V146_ELF_SWAP_HARDWARE_2026_12_03.md) records three GSP epochs, two verified CE2 copies and their guards per epoch, unload, FLR, VT-d reattach, and replacement of `sexgpu-nv` on one boot. | Proved for the diagnostic ELF-swap path after cooperative retirement. This does not prove crash recovery or graphics. |
| Dead PD53 | [v147](X17_GA104_V147_CRASH_CONTAINMENT_2026_12_03.md) records two completed copies, deliberate exit, old-pool quarantine, and a denied replacement. [v149](X17_GA104_V149_CRASH_POWER_CUT_2026_12_03.md) and [v150](X17_GA104_V150_CRASH_COLD_WAKE_2026_12_03.md) record a qualified cold cut and wake, without a new GPU epoch or old-pool retirement. | Keep the 64 MiB identity-mapped pool and requester context quarantined. |
| Post-wake firmware state | [v151 baseline](X17_GA104_CRASH_WPR2_BASELINE_2026_12_03.md) observed `WPR2_HI=0x00000e00`. It lacks a same-run pre-GSP WPR2 pair. | Nonzero HI blocks an unload/FLR success claim; a cold cut alone is not a WPR2 teardown receipt. |

The kernel's [restart path](../../kernel/src/service_restart.rs) sets
`GPU_QUARANTINED` on an unqualified GPU exit, clears Bus Master, and keeps old
DMA mapped. Its staged-swap branch calls `nvidia_admit_swap_epoch` only after
the old task and workers have stopped. [PCI admission](../../kernel/src/pci_command.rs)
requires the cooperative unload's qualified FLR, BAR0, VT-d and HDA receipts
before it grants a new epoch. The [survivor classifier](../../kernel/src/gpu_survivor_readback.rs)
brackets a read-only BAR0 observation with unchanged old-DMA and sibling
custody; even `observed_clear_reset_unproven` grants no reset or retirement.

The first **missing physical comparison** is a pre-GSP and post-wake WPR2
pair from one signed crash run. The older [v176 handoff](X17_GA104_CRASH_SURVIVOR_BASELINE_V176_2026_12_03.md)
staged that control. The later [v180 handoff](X17_GA104_SEQUENCER_GUARD_IMAGES_V179_V180_2026_12_03.md)
supersedes it with the guarded sequencer build. Its locally verified signed
image SHA-256 is
`a83c9d70af1d0c42f3a571b9598a2c66a97c69c078d8572df34a7f7697ce7641`.
No v180 x17 receipt is recorded here; a host signature or QEMU fallback is
not a crash-survivor hardware result.

For one fresh GPU epoch, capture the stable pre-GSP BOOT0 and WPR2 LO/HI,
both CE2 pass fences and guards, deliberate PD53 death, quarantine and
Bus Master readback, sibling HDA and old VT-d custody, confirmed cold cut
with both functions absent, the new cold generation, then guarded post-wake
PCI/BAR0/WPR2/CPU-control/flush and custody readbacks. Compare WPR2 only
inside that same signed run. Stop with the old pool retained if any read is
unavailable or unstable, faults appear, or HI remains nonzero. A zero HI is
still only an observation. The active survivor would need its own signed
firmware/VBIOS identity, SEC2 staging DMA, exclusive writable BAR0 and PCI
authority, bounded unload, and independently proved GPU idle/reset before
the old IOMMU mapping can be retired. Those capabilities do not follow from
the v146 graceful path.
