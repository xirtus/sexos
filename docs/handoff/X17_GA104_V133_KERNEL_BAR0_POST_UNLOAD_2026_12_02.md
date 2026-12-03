# x17 v133 kernel BAR0 read after graceful unload

Signed v133 (`36554a17f05b8a8f0e266ace46089e39d0a70bca4b54857b44f895087cee589b`) replaced only the x86 kernel and `sexgpu-nv` ELFs on accepted v132. It was accepted in slot B, and the one-time NVIDIA boot repeated both CE2 copies, identified VAS/registration retirement and graceful GSP unload. The x17 subsequently returned to the healthy normal v133 profile.

The new default-off diagnostic cleared PCI Bus Master through the held PD 53 device capability **after** the successful unload (`0x406 → 0x402`). The kernel then used its BOOT-sealed, four-page, read-only UC BAR0 window. Its PCI guard required the same `01:00.0` identity and BAR0, Memory decode on, Bus Master off, Transactions Pending clear, PM D0, and stable before/after PCI state. Two BAR0 reads agreed. The kernel receipt was:

`[nvidia.kernel_bar0.post_unload] pd=53 boot0=0xb74000a1 wpr2_hi=0x00000000 riscv_cpuctl=0x00000010 flush_low=0x00525660 flush_high=0x00000000 reset_verified=0 pool_reusable=0`

This independently confirms that the kernel can observe the same live GA104 after cooperative copy teardown: WPR2 is clear and the GSP active bit is off. The flush pointer is **still** the old DMA address and was not cleared. This is the expected pre-reset state, not a reset receipt. No FLR, requester invalidation, DMA pool release, or new GPU epoch ran. The next hardware step is a separate kernel-owned reset path with sibling-function, PCIe, IOMMU and BAR0 postflight checks; it must keep the old pool quarantined until those checks pass.

Filtered hardware lines and source-session hashes: `data/x17_v133_kernel_bar0/`. The complete Tether session remains local.
