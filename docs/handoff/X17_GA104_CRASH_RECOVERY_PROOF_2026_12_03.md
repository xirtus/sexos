# x17 GA104 crash-recovery proof model

`kernel/src/gpu_crash_recovery_policy.rs` models a **future** same-boot crash-recovery path. It has no hardware adapter or x17 enablement. The existing orderly FLR policy is unchanged.

The admitted starting observation is the signed v152 x17 receipt: PD53 crashed after two verified CE2 copies, its workers were reaped, a qualified D3cold cut removed both NVIDIA PCI functions, and a same-boot wake produced stable `WPR2_LO=0`, `WPR2_HI=0xe00`, `GSP_CPUCTL=0x10`, and zero flush words. The old `0x50000000..0x53ffffff` VT-d mapping remained quarantined. A nonzero WPR2 high value is **not** a clean reset under [NVIDIA R535](https://github.com/NVIDIA/open-gpu-kernel-modules/blob/535.113.01/src/nvidia/src/kernel/gpu/gsp/arch/turing/kernel_gsp_tu102.c#L955-L963) or [Nouveau](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/nvkm/subdev/gsp/r535.c#L1885-L1906).

The model requires four separate proofs:

1. A kernel-issued, monotonic crash ticket tied to PD53, the exact v152 BAR0/PCI state, and the still-mapped, quiet old DMA generation.
2. A fresh IOMMU-mapped recovery staging buffer owned by an unoccupied recovery PD and disjoint from the quarantined pool. The pinned `booter_unload-535.113.01.bin` digest is `09240c83595856a0fe70d2ab3ec7325455cd8adfc48ec7b47f6fced1e5431beb`.
3. A bounded signed FWSEC-SB and SEC2 unload receipt with `0xff/0xff` mailboxes, matching ticket, repeated `WPR2_HI=0`, stable PCI identity, and old DMA still quarantined. The source sequence is [OpenRM 535's booter helper](https://github.com/NVIDIA/open-gpu-kernel-modules/blob/535.113.01/src/nvidia/src/kernel/gpu/gsp/arch/turing/kernel_gsp_booter_tu102.c#L129-L192). Success in the v152 crash state is **not yet hardware proven**.
4. A distinct post-FLR receipt with repeated clean BAR0 reads and a VT-d requester detach, context invalidation, and IOTLB invalidation before a new epoch grant. This does not reuse the orderly FLR validator's nonzero old-flush-pointer precondition.

Every failed or partial gate leaves the old DMA mapped and quarantined and blocks a new epoch. A future adapter must obtain crash, firmware, PCI, and VT-d facts from kernel-owned operations; the recovery PD's claims alone cannot attest them. The pure `RecoveryLedger` makes crash nonces one-use and leaves failed attempts active. Host test: `rustc --edition=2021 --test tests/gpu_crash_recovery_policy.rs -o /tmp/gpu_crash_recovery_policy_test && /tmp/gpu_crash_recovery_policy_test`.
