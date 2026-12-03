# x17 v137 FLR BAR restoration and BAR0 postflight

Signed v137 (`e59ee738454f532f648098f3aef25a4a485a717f8afd33e1d0364d36e23e7180`) passed signature verification and QEMU desktop heartbeat. The x17 accepted it in slot B, ran the one-time NVIDIA profile, and returned to the healthy normal v137 profile.

After two verified CE2 copies, identified RM object retirement and graceful GSP unload, the kernel repeated the live pre-FLR qualification. It then issued one PCIe FLR, waited 129 ticks, and verified both PCI function IDs. The GPU's BAR address fields were cleared by FLR as in v136. The kernel restored the saved BAR dwords with memory decode and Bus Master off, verified exact PCI readback, and enabled only memory decode. The physical receipt was:

```text
[nvidia.kernel_flr.restore] pd=53 command=0x0002
  bars=[0x83000000,0x6000000000,0x6200000000] bus_master=0 pool_reusable=0
[nvidia.kernel_flr.bar0_postflight] ok=1 boot0=0xb74000a1
  wpr2_hi=0x00000000 riscv_cpuctl=0x00000010
  flush_low=0x00000000 flush_high=0x00000000
  reset_verified=0 pool_reusable=0
```

The BAR0 window performed two stable UC supervisor reads of each allowed register with PCI guards before and after. The pure postflight validator then checked the saved chip ID, restored BAR addresses, Bus Master off, no pending PCI transactions, WPR2 clear, inactive GSP and zero flush pointer. This is hardware evidence that FLR reset the relevant GPU register state and that BAR restoration worked on this run.

**The old 64 MiB DMA pool remains reserved.** The current diagnostic has not run a post-reset VT-d requester/context invalidation or proved an independent new GSP epoch. Neither the driver nor kernel marks `reset_verified` or `pool_reusable`. The next step is a kernel-owned, fail-closed requester custody transition with an exact post-invalidation receipt. Only after that and a fresh GPU boot with independent copy fences should A → B → A replacement be claimed.
